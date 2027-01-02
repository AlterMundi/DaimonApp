//! Original authenticated conversation inputs, independent of Telegram updates.
//! Capturing text is not native acceptance; uncertain transport is never replayed.
mod portable;
use super::*;
use anyhow::bail;
pub(crate) use portable::PortableSteerBegin;
pub(super) use portable::{
    general_earlier_original_on, general_earlier_originals_on, portable_controller_input_on,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Untrusted client media progress attached to one original, never hearing proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationPlayback {
    pub source: String,
    pub revision: String,
    pub segment_offset: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub word_offset: Option<usize>,
    pub position_millis: u64,
    pub duration_millis: Option<u64>,
    pub state: String,
}
const PLAYBACK_GUIDANCE: &str = "Client-reported media progress at input capture, not proof of human hearing or comprehension. segment_offset is a selected source text segment boundary (live prefixes may be provisional); position/duration are media milliseconds. Optional word_offset is a device-reported canonical boundary derived from provider word-end timestamps for an exactly matched speech projection; seeking or partial playback can occur, so it is not proof that the preceding text was heard. This metadata does not select a destination, answer or approval, cancel native work, or instruct resumption. Use playback_context with this input_ref to inspect the frozen report and bounded canonical source text on demand if relevant; it may be stale or unrelated.";

impl ConversationPlayback {
    pub fn validate(&self) -> Result<()> {
        let source = ConversationReply {
            source: self.source.clone(),
            revision: self.revision.clone(),
            context_only: true,
        };
        let native = self
            .source
            .strip_prefix("native:")
            .and_then(|v| v.parse::<i64>().ok())
            .is_some_and(|id| id > 0 && self.source == format!("native:{id}"));
        let live =
            super::presentation::live_speech_bounds(&self.source).is_some_and(|(start, end)| {
                self.segment_offset == start && self.word_offset.is_none_or(|p| p <= end)
            });
        if ((!native && !live && source.validate_context().is_err())
            || self.revision.len() != 64
            || !self
                .revision
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
            || self.word_offset.is_some_and(|v| {
                v < self.segment_offset || v > 1_000_000 || v - self.segment_offset > 1600
            })
            || self.segment_offset > 1_000_000
            || self.position_millis > 3_600_000
            || self
                .duration_millis
                .is_some_and(|v| v == 0 || v > 3_600_000)
            || !matches!(self.state.as_str(), "playing" | "paused" | "interrupted")
        {
            bail!("Invalid bounded device playback context");
        }
        Ok(())
    }
}

/// Frozen human sources and separately attributed assistant formulation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForegroundSource {
    pub id: String,
    pub capture_order: i64,
    pub text: String,
    pub text_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<ConversationVoice>,
    pub question_versions: Option<std::collections::BTreeMap<String, String>>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForegroundDelegation {
    pub intent_id: String,
    pub dialogue_id: String,
    pub formulation: String,
    pub sources: Vec<ForegroundSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_window: Option<crate::voice::PublicLiveWindow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationInput {
    pub id: String,
    pub human: i64,
    pub entry: SessionKey,
    pub session: i64,
    pub native: String,
    pub epoch: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_matrix: Option<PrivateMatrixSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) portable: Option<portable::Selection>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) private_matrix_host_access: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) paired_actor: bool,
    /// The native worker reported that this original of a Claude-served
    /// general entered its session. An observation, not a reply.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) native_input_accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_matrix_origin: Option<PrivateMatrixOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) private_matrix_reply: Option<crate::store::WeOriginal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tribu_source: Option<crate::interaction::TribuSource>,
    /// Retained voice-layer exchange, separate from an admitted work request.
    /// The identifier groups originals; it is not provider or execution authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_dialogue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_delegation: Option<ForegroundDelegation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual: Option<crate::visual::VisualSelection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<crate::files::FileReference>,
    /// Bounded owned question versions present before capture/ASR, not device hints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_versions: Option<std::collections::BTreeMap<String, String>>,
    /// Client's frozen capture-time restriction; never adds owned questions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_questions: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<ConversationVoice>,
    /// Operator trace only; ordinary submission responses intentionally omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_failure: Option<crate::voice::VoiceFailureDiagnostic>,
    /// The bounded reason of that failure, for the person's own answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_failure_cause: Option<crate::voice::VoiceFailureCause>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<ConversationReply>,
    /// Text digest of an exact owned result observed at original capture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reply_text_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback: Option<ConversationPlayback>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<ConversationFocus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<ConversationRouting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_limit: Option<crate::interaction::SubscriptionLimit>,
    /// Client surface and device class reported by the client at capture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<crate::client_surface::ClientSurface>,
    pub phase: String,
    pub local_turn: Option<i64>,
    pub retired: bool,
}

enum SelectedRoute {
    PairedOriginal,
    Signed(PrivateMatrixSelection, bool),
    Portable(portable::Selection),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateMatrixSelection {
    pub sender: crate::interaction::MatrixDestination,
    pub recipient: crate::interaction::MatrixDestination,
    pub thread_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateMatrixOrigin {
    pub message_id: String,
    pub message_hash: String,
    pub receipt_event_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationVoice {
    /// Frozen for this original, including recovery. Older strict readers must
    /// not be selected after a profiled capture has been admitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcription_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_interrupt: Option<bool>,
    /// Server-selected archive protection; a transcript alone cannot retire it.
    /// Omission preserves ordinary ephemeral media behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preserve_original: Option<bool>,
    pub audio_sha256: String,
    pub mime: String,
    /// Device-reported stop, not proof that the human intended to continue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_stop: Option<String>,
    /// It had waited when it came in (#1788): its words are content, never an
    /// order. The first capture decides it; a retry does not change it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub late: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcription: Option<crate::voice::TranscriptSource>,
}
impl ConversationVoice {
    pub fn validate(&self) -> Result<()> {
        if self.avatar_interrupt.is_some()
            && !(self.avatar_interrupt == Some(true)
                && self.transcription_profile.as_deref() == Some("openai-live")
                && self.capture_stop.is_none())
        {
            bail!("Avatar interruption requires a complete prepared OpenAI recording");
        }
        if self.transcription_profile.as_ref().is_some_and(|v| {
            v.is_empty()
                || v.len() > 32
                || !v
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        }) || self
            .capture_stop
            .as_deref()
            .is_some_and(|v| !matches!(v, "duration_limit" | "audio_flush_unconfirmed"))
            || self.audio_sha256.len() != 64
            || !self
                .audio_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !matches!(
                self.mime.as_str(),
                "audio/webm"
                    | "audio/webm;codecs=opus"
                    | "audio/ogg"
                    | "audio/ogg;codecs=opus"
                    | "audio/mp4"
                    | "audio/wav"
                    | "audio/mpeg"
            )
        {
            bail!("Invalid committed voice source");
        }
        Ok(())
    }
}
impl ConversationInput {
    pub(crate) fn selected_claude_goal(&self) -> bool {
        self.paired_actor
            && !self.retired
            && self.voice.is_none()
            && self.tribu_source.is_none()
            && self.foreground_dialogue.is_none()
            && self.foreground_delegation.is_none()
            && self.visual.is_none()
            && self.files.is_empty()
            && self.playback.is_none()
            && self.reply.as_ref().is_some_and(|reply| {
                !reply.context_only
                    && reply
                        .source
                        .strip_prefix("session:")
                        .is_some_and(|id| !id.contains('/'))
            })
            && crate::interaction::native_claude_goal(&self.text)
    }

    pub fn foreground_context(&self) -> String {
        self.foreground_delegation.as_ref().map_or_else(String::new, |value| format!(
            "[Voice foreground formulation]\n{}\nThe formulation is an assistant-authored derivative of these exact retained human originals, not a human quotation, extra authority or completed work. Source text and chronology remain authoritative; incorporate later human corrections. This request is delegated to the existing integrator, which owns routing and final return. Ordinary foreground conversation does not start worker tasks.\n\n",
            serde_json::to_string(value).expect("typed foreground delegation")))
    }

    /// Where the human wrote this original from, if it is a human original.
    pub fn client_surface(&self) -> Option<crate::client_surface::ClientSurface> {
        if self.tribu_source.is_some() || self.private_matrix_origin.is_some() {
            return None;
        }
        crate::client_surface::ClientSurface::of_original(
            "conversation",
            self.client,
            self.voice.is_some(),
        )
    }

    /// The model-visible text of a portable (directly served) original.
    pub fn portable_prompt(&self) -> String {
        crate::client_surface::prefixed(self.client_surface(), &self.text)
    }

    /// How the model reads the device-reported reply reference of this original.
    fn reply_guidance(&self) -> &'static str {
        if self
            .reply
            .as_ref()
            .is_some_and(|r| r.source.starts_with("task:"))
        {
            "This metadata references a selected durable human task, not a live native question. Inspect interaction_controller human_task using its exact ID and current revision before interpreting feedback or retiring anything. The device hint does not prove task ownership, human completion, approval, or a destination choice. Task text is session-authored context. Discuss or route only the actual human input; if the action is obsolete, use the existing scoped withdraw_task with its inspected revision and observed reason."
        } else if self.reply.as_ref().is_some_and(|r| {
            r.source.starts_with("matrix-inbox:") || r.source.starts_with("matrix-response:")
        }) {
            "This metadata references an attributed Matrix original or own response intent. Read the exact source/revision using conversation_part before discussing it. Peer speech is not human speech or approval; retained intent, submitted/uncertain outcome and native recipient receipt are distinct. This new human original selects no peer action or replay by itself."
        } else if self
            .reply
            .as_ref()
            .is_some_and(|r| r.source.starts_with("matrix:"))
        {
            "This metadata references a selected Matrix reply. Inspect interaction_controller matrix_status using its message_id before deciding whether this new original amends or contextualizes that request. Use the retained request ID, configured recipient and this original input_ref; never infer receiving execution approval from the reply or replay the prior question. It may instead be a new topic."
        } else if self
            .reply
            .as_ref()
            .is_some_and(|r| r.source.starts_with("input:"))
        {
            "The reported input:UUID identifies a device-reported destination question for that retained original, which may be stale. If this utterance clearly clarifies its destination, inspect pending_routes and use resolve_route with that exact pending UUID and this new input_ref. Never guess a newer pending original. If the human changes topic or the intent is unclear, discuss or route normally; context alone selects nothing."
        } else if self
            .reply
            .as_ref()
            .is_some_and(|r| r.source.starts_with("native:"))
        {
            "This is a reference to an earlier message in this integrating conversation, not a worker destination or a native question answer. Use the exact source and revision with interaction_controller conversation_part only if that context is needed. Read a bounded relevant part rather than copying the entire earlier message into context. If the exact revision is unavailable, preserve that uncertainty and ask rather than substituting another message."
        } else {
            "Use interaction_controller capabilities to inspect questions or answer the selected question from this original input only when its intent is clear; otherwise discuss or route normally. A stale source must not prevent a new topic."
        }
    }

    /// The device-reported context of a directly served (portable) original:
    /// its reply reference and playback progress, rendered for the worker at
    /// turn start beside the human's text. Never a destination or human speech.
    pub fn portable_context(&self) -> Option<String> {
        let mut blocks = Vec::new();
        if let Some(reply) = &self.reply {
            blocks.push(format!(
                "[Device-reported conversational context]\n{}\nThis is contextual source metadata, not a human destination or answer selection and not proof of hearing. Interpret the current input below. {}",
                serde_json::json!({"input_ref":self.id,"reply":reply,"focus":self.focus}),
                self.reply_guidance()
            ));
        }
        if let Some(playback) = &self.playback {
            blocks.push(format!(
                "[Device-reported playback context]\n{}\n{PLAYBACK_GUIDANCE}",
                serde_json::json!({"input_ref":self.id,"playback":playback})
            ));
        }
        (!blocks.is_empty()).then(|| blocks.join("\n\n"))
    }

    pub fn rendered(&self) -> String {
        crate::client_surface::after_header(self.client_surface(), &self.rendered_body())
    }

    fn rendered_body(&self) -> String {
        let text = format!(
            "{}{}{}{}",
            self.tribu_source
                .as_ref()
                .map(|s| s.rendered())
                .unwrap_or_default(),
            self.foreground_context(),
            self.visual
                .as_ref()
                .map(|v| v.rendered())
                .unwrap_or_default(),
            self.answer_text()
        );
        let questions = self.question_versions.as_ref().map(|v| v.len());
        let rendered = if self.reply.as_ref().is_some_and(|r| r.context_only) {
            let guidance = self.reply_guidance();
            format!(
                "[Device-reported conversational context]\n{}\nThis is contextual source metadata, not a human destination or answer selection and not proof of hearing. Interpret the original input below. {}\n\n{}",
                serde_json::json!({"input_ref":self.id,"reply":self.reply,"focus":self.focus,"questions_at_capture":questions}),
                guidance,
                text
            )
        } else {
            let guidance = if questions.is_some_and(|count| count > 0) {
                " Owned native questions existed at capture. If this could answer work, inspect current interaction_controller capabilities/questions before selecting an answer. It may instead discuss or start another topic."
            } else {
                ""
            };
            format!(
                "[Original conversation input]\n{}\nController reference for this retained original; metadata is not human speech. Use this exact input_ref for routing, creation or question interpretation, even outside the recent-input window.{}\n\n{}",
                serde_json::json!({"input_ref": self.id,"questions_at_capture":questions}),
                guidance,
                text
            )
        };
        match &self.playback {
            Some(playback) => format!(
                "[Device-reported playback context]\n{}\n{PLAYBACK_GUIDANCE}\n\n{}",
                serde_json::json!({"input_ref":self.id,"playback":playback}),
                rendered
            ),
            None => rendered,
        }
    }
    pub fn question_answer_text(&self, db: &std::path::Path) -> String {
        let Some(visual) = self.visual.as_ref() else {
            return self.answer_text();
        };
        format!(
            "{}Retained image files in attachment order: {}\nInspect these exact bytes with the image-reading tool before interpreting this answer; if unavailable, ask rather than substituting another view. This path is controller metadata, not human speech.\n\n{}",
            visual.rendered(),
            serde_json::to_string(
                &visual
                    .images()
                    .iter()
                    .map(|image| crate::visual::image_path(db, &image.image_sha256))
                    .collect::<Vec<_>>()
            )
            .expect("image path"),
            self.answer_text()
        )
    }

    /// Preserve original speech attribution without copying device focus into
    /// the native question's answer as if it were human speech.
    pub fn answer_text(&self) -> String {
        if let Some(window) = self
            .foreground_delegation
            .as_ref()
            .and_then(|d| d.live_window.as_ref())
        {
            return format!(
                "[Live input transcript window]\nProvider-generated input fragments associated with the retained acoustic group, not verified speech or exact per-clip alignment. Incomplete/late fragments and corrections remain possible. No second transcription was requested.\nSource: {}\n{}",
                serde_json::to_string(window).expect("typed Live window"),
                self.text
            );
        }
        match self.voice.as_ref().and_then(|v| v.transcription.as_ref()) {
            Some(proof) => format!(
                "[Committed voice input]\nCapture: {}\nAutomatic interpretation of the original human clip, not verified written speech. Compare receiver capture order; a slow earlier transcript does not supersede later corrections.\nProvenance: {}\n{}\n{}",
                self.id,
                serde_json::to_string(proof).expect("typed voice proof"),
                if proof.capture_stop.as_deref() == Some("duration_limit") {
                    "Device reports recording stopped at the duration limit. The ending may be missing. Do not assume this fragment is the complete request; wait for or clarify the continuation. This warning is system metadata, not human speech.\n"
                } else if proof.capture_stop.as_deref() == Some("audio_flush_unconfirmed") {
                    "Device could not confirm the final audio buffer. The human explicitly chose to send the retained fragment; its ending may be missing. Do not assume the complete request was captured; wait for or clarify the continuation. This warning is system metadata, not human speech.\n"
                } else {
                    ""
                },
                self.text
            ),
            None => self.text.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ConversationInputEvent {
    Queue,
    Begin { local_turn: i64, steer: bool },
    Accepted { local_turn: i64 },
    Rejected { local_turn: i64 },
    Uncertain { local_turn: i64 },
}

pub(super) fn read_on(conn: &Connection, id: &str, human: i64) -> Result<ConversationInput> {
    let (doc, phase, local_turn, retired): (String, String, Option<i64>, bool) = conn
        .query_row(
            "SELECT doc,phase,local_turn,retired FROM conversation_inputs WHERE id=?1 AND human_id=?2",
            params![id, human],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .context("Original conversation input unavailable")?;
    let mut input: ConversationInput = serde_json::from_str(&doc)?;
    input.phase = phase;
    input.local_turn = local_turn;
    input.retired = if input.portable.is_some() {
        !portable::current_on(conn, &input)?
    } else {
        retired
    };
    if let Some(route) = input.routing.as_mut()
        && let Some(instruction) = &route.instruction
    {
        let selected: Option<(String, Option<String>, bool, bool, bool)> = conn
            .query_row(
                "SELECT phase,json_extract(doc,'$.subscription_limit'),
                 coalesce(json_extract(doc,'$.context_unavailable'),0),
                 coalesce(json_extract(doc,'$.goal_control_unavailable'),0),
                 coalesce(json_extract(doc,'$.native_tool_declined'),0)
                 FROM interaction_instructions WHERE id=?1",
                [instruction],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        if let Some((
            phase,
            limit,
            context_unavailable,
            goal_control_unavailable,
            native_tool_declined,
        )) = selected
        {
            route.phase = phase;
            route.subscription_limit = limit.as_deref().map(serde_json::from_str).transpose()?;
            route.context_unavailable = context_unavailable;
            route.goal_control_unavailable = goal_control_unavailable;
            route.native_tool_declined = native_tool_declined;
        } else {
            route.phase = "unavailable".into();
        }
    }
    Ok(input)
}

fn projected_phase_on<'a>(
    conn: &Connection,
    input: &'a ConversationInput,
    writer: &str,
) -> Result<&'a str> {
    let Some(origin) = input.private_matrix_origin.as_ref() else {
        return Ok(&input.phase);
    };
    if input.phase != "matrix_received" {
        return Ok(&input.phase);
    }
    let attempt: Option<(String, bool)> = conn
        .query_row(
            "SELECT phase, json_extract(doc,'$.instance')=?5
                OR (phase<>'returning' AND json_extract(submission,'$.conversation') IS NOT NULL)
            FROM interaction_matrix_requests
            WHERE human_id=?1 AND entry_session=?2 AND source_channel='/we' AND source_event=?3
                AND (claude_input=?4 OR claude_input IS NULL)",
            params![
                input.human,
                input.session,
                origin.message_id,
                input.id,
                writer
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(
        match attempt
            .as_ref()
            .map(|(phase, current)| (phase.as_str(), *current))
        {
            Some(("rejected", _) | ("starting", false)) => "claude_rejected",
            Some(
                ("provider_uncertain" | "return_uncertain" | "result_retained", _)
                | ("provider_exposed" | "returning" | "delivered", false),
            ) => "claude_unconfirmed",
            _ => &input.phase,
        },
    )
}

// A paired human's original in an owned portable topic can also be shown in
// their integrating conversation. The admitted route fixes the actual source
// and target. Raw Telegram traffic from unrelated topics stays scoped locally.
const DIRECT_PORTABLE_TELEGRAM_OUTCOME: &str = "(
    SELECT json_array(
        CASE WHEN r.phase='submitting' AND json_extract(r.doc,'$.native_input_accepted')=1
              AND EXISTS(SELECT 1 FROM turns t
                JOIN conversation_entry_generations g ON g.session_id=t.session_id AND g.generation=t.execution_generation
                WHERE t.id=json_extract(r.doc,'$.local_turn') AND t.session_id=w.id
                  AND t.from_user_id=x.human_id AND t.status='running'
                  AND t.execution_harness=json_extract(r.doc,'$.target_execution.harness')
                  AND t.native_thread_id=json_extract(r.doc,'$.native_thread'))
             THEN 'accepted' ELSE r.phase END,
        coalesce(json_extract(r.doc,'$.native_tool_declined'),0)=1,
        json_extract(r.doc,'$.subscription_limit')) FROM interaction_sources x
    JOIN interaction_instructions r ON r.input_id=x.id
    JOIN sessions w ON w.id=r.session_id
    WHERE x.update_id=i.update_id AND x.human_id=?1 AND w.creator_user_id=?1
      AND x.channel LIKE 'telegram:%' AND x.origin_chat=?2 AND w.chat_id=x.origin_chat
      AND w.thread_id=x.origin_thread AND x.origin_message IS NOT NULL
      AND x.origin_thread=COALESCE(json_extract(i.payload_json,'$.message.message_thread_id'),0)
      AND x.origin_message=json_extract(i.payload_json,'$.message.message_id')
      AND json_extract(r.doc,'$.target_execution.harness') IN ('claude','antigravity','goose','muse','qwen','minimax')
      AND json_type(x.doc,'$.tribu_source') IS NOT 'object'
      AND NOT EXISTS(SELECT 1 FROM interaction_session_authors a WHERE a.input_id=x.id)
    LIMIT 1)";

/// Historical inspection never grants admission or refreshes a voice transcript.
fn trace_original_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    id: &str,
) -> Result<serde_json::Value> {
    use serde_json::json;
    let (session, _) = super::presentation::entry_on(conn, human, entry)?;
    if let Some(value) = id.strip_prefix("telegram:") {
        let update_id: i64 = value.parse()?;
        if update_id < 0 || update_id.to_string() != value {
            bail!("Invalid Telegram input identity");
        }
        let (raw, phase, portable_outcome): (String, String, Option<String>) = conn.query_row(
            &format!(
                "SELECT payload_json,status,{DIRECT_PORTABLE_TELEGRAM_OUTCOME}
                      FROM incoming_updates i WHERE update_id=?3"
            ),
            params![human, entry.chat_id, update_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let (portable_phase, native_tool_declined, subscription_limit) = portable_outcome
            .as_deref()
            .map(
                serde_json::from_str::<(String, u8, Option<crate::interaction::SubscriptionLimit>)>,
            )
            .transpose()?
            .map(|(phase, declined, limit)| (Some(phase), declined == 1, limit))
            .unwrap_or((None, false, None));
        let update: crate::telegram::Update = serde_json::from_str(&raw)?;
        let message = update.message.context("No original message")?;
        let origin_thread = message.message_thread_id.unwrap_or(0);
        if message
            .from
            .as_ref()
            .is_none_or(|u| u.id != human || u.is_bot)
            || message.chat.id != entry.chat_id
            || (origin_thread != entry.thread_id
                && (portable_phase.is_none() || message.text.is_none()))
        {
            bail!("Telegram original is outside this owned entry");
        }
        let (text, voice, retired) = if let Some(text) = message.text {
            (text, None, false)
        } else {
            let voice = message.voice.context("No original text or voice")?;
            let retained:Option<(String,Option<String>,Option<String>)>=conn.query_row("SELECT phase,text,source FROM interaction_voice_inputs WHERE update_id=?1 AND human_id=?2 AND session_id=?3",params![update_id,human,session],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
            let (state, text, source) = retained.unwrap_or(("not_prepared".into(), None, None));
            if let Some(raw) = source {
                let source: crate::voice::TranscriptSource = serde_json::from_str(&raw)?;
                if source.telegram_file_id.as_deref() != Some(voice.file_id.as_str()) {
                    bail!("Original voice changed");
                }
            } else if text.is_some() {
                bail!("Transcript support unavailable");
            }
            (
                text.unwrap_or_default(),
                Some(json!({"phase":state})),
                state == "retired",
            )
        };
        return Ok(
            json!({"id":id,"text":text,"voice":voice,"phase":phase,"retired":retired,"routing":null,"channel_kind":"telegram","source_event":value,"update_id":update_id,"origin_thread":origin_thread,"portable_phase":portable_phase,"native_tool_declined":native_tool_declined,"subscription_limit":subscription_limit}),
        );
    }
    let input = read_on(conn, id, human)?;
    if input.entry != entry || input.session != session {
        bail!("Input belongs to another conversation");
    }
    Ok(
        json!({"id":input.id,"text":input.text,"voice_failure":input.voice_failure,"voice_failure_cause":input.voice_failure_cause,"voice":input.voice.as_ref().map(|v|json!({"audio_sha256":v.audio_sha256,"mime":v.mime,"capture_stop":v.capture_stop})),"phase":input.phase,"retired":input.retired,"routing":input.routing,"channel_kind":"conversation","source_event":input.id,"update_id":null}),
    )
}

pub(super) fn eligible_on(conn: &Connection, input: &ConversationInput) -> Result<()> {
    eligible_carried_on(conn, input, &[])
}

/// `carried`: exact earlier admission epochs a pinned selection was carried
/// across by its own guarded re-arm; empty for every new admission.
pub(super) fn eligible_carried_on(
    conn: &Connection,
    input: &ConversationInput,
    carried: &[String],
) -> Result<()> {
    deliverable_on(conn, input)?;
    eligible_binding_carried_on(conn, input, carried)
}

/// Whether it is this path that delivers it, and now.
pub(super) fn deliverable_on(conn: &Connection, input: &ConversationInput) -> Result<()> {
    let own_portable = input.private_matrix.is_none()
        && input.portable.is_some()
        && input.local_turn.is_some()
        && crate::store::PORTABLE_ORIGINAL_TURN
            .try_with(|turn| *turn == input.local_turn)
            .unwrap_or(false);
    if (input.private_matrix.is_some() || input.portable.is_some()) && !own_portable {
        bail!("Original belongs to its selected harness delivery path");
    }
    if input.foreground_dialogue.is_some() && input.foreground_delegation.is_none() {
        bail!("Foreground conversation has not been delegated as work");
    }
    if input.tribu_source.is_some() && super::tribu::paused_on(conn, input.entry)? {
        bail!("Tribu ingress is paused");
    }
    Ok(())
}

const VOICE_ASKED: &str =
    "SELECT json_extract(details_json,'$.original'),MAX(json_extract(details_json,'$.asked'))
     FROM audit_log WHERE action='conversation_voice_again'
     AND json_extract(details_json,'$.original') IN (SELECT value FROM json_each(?1)) GROUP BY 1";

/// How many new transcriptions the person asked for, of each of these clips
/// that has any. The audit row each claim writes is the only place of it: no
/// writer of the document, of this or an earlier release, can lose it.
fn voice_asked_on(conn: &Connection, ids: &[&str]) -> Result<HashMap<String, u32>> {
    Ok(conn
        .prepare(VOICE_ASKED)?
        .query_map([serde_json::to_string(ids)?], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// Fixed words, for the person's client. A clip without sound is told as such:
/// the same bytes would give the same silence.
fn voice_again_refusal_on(
    conn: &Connection,
    input: &ConversationInput,
) -> Result<Option<&'static str>> {
    let Some(voice) = &input.voice else {
        return Ok(Some("not_a_voice"));
    };
    Ok(if voice.transcription.is_some() {
        Some("transcribed")
    } else if input.phase == "preparing" {
        Some("preparing")
    } else if input.foreground_dialogue.is_some() || voice.avatar_interrupt == Some(true) {
        Some("live_voice")
    } else if input.phase != "preparation_unconfirmed" {
        Some("not_failed")
    } else if input
        .voice_failure
        .as_ref()
        .is_some_and(|f| f.stage == crate::voice::VoiceFailureStage::AudioSignal)
        || input
            .voice_failure_cause
            .is_some_and(|c| c.class == crate::voice::VoiceFailureClass::Silence)
    {
        Some("silence")
    } else if input.retired
        || super::presentation::entry_on(conn, input.human, input.entry)?
            != (input.session, input.native.clone())
    {
        Some("conversation_changed")
    } else if super::stopping::fenced_on(conn, input.entry)?
        || super::maintenance_writer_held_on(conn, input.entry)?
    {
        Some("held")
    } else if validate_source_attachments(conn, input).is_err() {
        Some("attachment_missing")
    } else {
        None
    })
}

pub(super) fn eligible_binding_on(conn: &Connection, input: &ConversationInput) -> Result<()> {
    eligible_binding_carried_on(conn, input, &[])
}

fn eligible_binding_carried_on(
    conn: &Connection,
    input: &ConversationInput,
    carried: &[String],
) -> Result<()> {
    let (session, native) = super::presentation::entry_on(conn, input.human, input.entry)?;
    if input.retired
        || session != input.session
        || native != input.native
        || (super::stopping::admission_epoch_on(conn, input.entry)? != input.epoch
            && !carried.contains(&input.epoch))
        || super::stopping::fenced_on(conn, input.entry)?
        || super::maintenance_writer_held_on(conn, input.entry)?
    {
        bail!("Original conversation input binding or admission generation retired");
    }
    validate_source_attachments(conn, input)
}

/// An already admitted worker instruction carries its own immutable routing
/// receipt. Its direct portable source still has to belong to the live owner,
/// generation and admission epoch, even after the integrating turn settles.
pub(super) fn eligible_dispatched_source_on(
    conn: &Connection,
    input: &ConversationInput,
    writer: &str,
) -> Result<()> {
    if input.portable.is_none() {
        return eligible_on(conn, input);
    }
    if !portable::admitted_on(conn, input, writer)? {
        bail!("Portable source binding or admission generation retired");
    }
    validate_source_attachments(conn, input)
}

pub(super) fn validate_source_attachments(
    conn: &Connection,
    input: &ConversationInput,
) -> Result<()> {
    crate::files::attachments(
        std::path::Path::new(conn.path().context("File storage unavailable")?),
        &input.files,
    )?;
    if let Some(visual) = input.visual.as_ref() {
        crate::visual::attachments(
            std::path::Path::new(conn.path().context("Image storage unavailable")?),
            Some(visual),
        )?;
    }
    Ok(())
}

/// Select presentation by receiver capture order, without admitting direct input
/// to the routing controller. A delayed transcript cannot replace a newer choice.
pub(super) fn select_return_on(
    conn: &Connection,
    human: i64,
    native: &str,
    source: &str,
) -> Result<()> {
    let order = |id: &str| -> Result<Option<i64>> {
        let (channel, event) = id
            .strip_prefix("telegram:")
            .map_or(("conversation", id), |v| ("telegram", v));
        Ok(conn
            .query_row(
                "SELECT id FROM original_ingress_order WHERE channel=?1 AND event_id=?2",
                params![channel, event],
                |r| r.get(0),
            )
            .optional()?)
    };
    let previous: Option<String> = conn
        .query_row(
            "SELECT source_input FROM conversation_returns WHERE human_id=?1 AND native_thread=?2",
            params![human, native],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(previous) = previous {
        if previous == source {
            return Ok(());
        }
        if let Some(old) = order(&previous)? {
            if order(source)?.is_none_or(|new| new <= old) {
                return Ok(());
            }
        }
    }
    conn.execute("INSERT INTO conversation_returns(human_id,native_thread,source_input,selected_at) VALUES(?1,?2,?3,?4) ON CONFLICT(human_id,native_thread) DO UPDATE SET source_input=excluded.source_input,selected_at=excluded.selected_at", params![human,native,source,now_string()])?;
    Ok(())
}

impl Store {
    pub(super) fn init_conversation_inputs(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch("CREATE TABLE IF NOT EXISTS conversation_inputs(
            id TEXT PRIMARY KEY,human_id INTEGER NOT NULL,session_id INTEGER NOT NULL,
            native_thread TEXT NOT NULL,phase TEXT NOT NULL,local_turn INTEGER,retired INTEGER NOT NULL DEFAULT 0,
            doc TEXT NOT NULL,instance_id TEXT NOT NULL,created_at TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS conversation_inputs_entry ON conversation_inputs(session_id,human_id,native_thread);
            CREATE INDEX IF NOT EXISTS conversation_inputs_queued ON conversation_inputs(session_id,human_id,native_thread,instance_id)
                WHERE phase='queued' AND retired=0;
            DROP INDEX IF EXISTS conversation_inputs_unconfirmed;
            CREATE INDEX IF NOT EXISTS conversation_inputs_unwritten ON conversation_inputs(human_id,created_at)
                WHERE phase IN ('preparation_unconfirmed','retained_unsent');
            CREATE INDEX IF NOT EXISTS audit_log_voice_again ON audit_log(json_extract(details_json,'$.original'))
                WHERE action='conversation_voice_again';")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS conversation_returns(
            human_id INTEGER NOT NULL,native_thread TEXT NOT NULL,source_input TEXT NOT NULL,
            selected_at TEXT NOT NULL,PRIMARY KEY(human_id,native_thread));
            CREATE INDEX IF NOT EXISTS conversation_returns_native ON conversation_returns(native_thread);",
        )?;
        // These are retained source identities, not live foreign keys. Retire
        // monotonically even when a binding or grant is subsequently restored.
        let continuity = super::conversation_entry::CODEX_PROJECT_CONTINUATION;
        conn.execute_batch(&format!("BEGIN IMMEDIATE; DROP TRIGGER IF EXISTS conversation_input_binding_retired;
            CREATE TRIGGER conversation_input_binding_retired AFTER UPDATE OF codex_thread_id,force_fresh_thread,creator_user_id ON sessions
            WHEN NOT ({continuity}) BEGIN
            UPDATE conversation_inputs SET retired=1 WHERE session_id=NEW.id AND (native_thread IS NOT NEW.codex_thread_id OR NEW.force_fresh_thread=1 OR human_id!=NEW.creator_user_id); END;
            CREATE TRIGGER IF NOT EXISTS conversation_input_session_deleted AFTER DELETE ON sessions BEGIN UPDATE conversation_inputs SET retired=1 WHERE session_id=OLD.id; END;
            CREATE TRIGGER IF NOT EXISTS conversation_input_owner_revoked AFTER UPDATE OF allowed ON users WHEN NEW.allowed=0 BEGIN UPDATE conversation_inputs SET retired=1 WHERE human_id=NEW.tg_user_id; END; COMMIT;"))?;
        // A held reply may not silently adopt an unrelated native replacement or
        // a restored ownership grant. Initial native establishment is compatible;
        // fresh human inputs can select the current logical session after renewal.
        conn.execute_batch(&format!("BEGIN IMMEDIATE; DROP TRIGGER IF EXISTS conversation_focus_binding_retired;
            CREATE TRIGGER conversation_focus_binding_retired AFTER UPDATE OF codex_thread_id,force_fresh_thread,creator_user_id ON sessions
            WHEN ((OLD.codex_thread_id IS NOT NULL AND OLD.codex_thread_id IS NOT NEW.codex_thread_id)
                OR NEW.force_fresh_thread=1 OR OLD.creator_user_id!=NEW.creator_user_id)
              AND NOT ({continuity}) BEGIN
            UPDATE conversation_inputs SET doc=json_set(doc,'$.focus.retired',json('true')) WHERE json_extract(doc,'$.focus.session')=NEW.id AND phase IN ('preparing','preparation_unconfirmed','retained','queued','awaiting_target','retained_unsent'); END;
            CREATE TRIGGER IF NOT EXISTS conversation_focus_session_deleted AFTER DELETE ON sessions BEGIN
            UPDATE conversation_inputs SET doc=json_set(doc,'$.focus.retired',json('true')) WHERE json_extract(doc,'$.focus.session')=OLD.id AND phase IN ('preparing','retained','queued','awaiting_target'); END; COMMIT;"))?;
        let recovery = conn.unchecked_transaction()?;
        portable::recover_retired_writer(&recovery, &self.instance_id)?;
        recovery.execute("UPDATE conversation_inputs SET phase=CASE WHEN phase IN ('sending','steering') THEN 'uncertain' WHEN phase='preparing' THEN 'preparation_unconfirmed' ELSE 'retained_unsent' END WHERE instance_id!=?1 AND phase IN ('retained','queued','sending','steering','preparing')",[&self.instance_id])?;
        recovery.commit()?;
        Ok(())
    }

    /// Retain exact owner-authenticated text before any native write. UUID reuse
    /// inspects the original outcome; it never authorizes another submission.
    #[cfg(test)]
    pub fn conversation_input_capture(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        text: &str,
    ) -> Result<(ConversationInput, bool)> {
        self.conversation_input_capture_reply(human, entry, binding, id, text, None)
    }

    #[cfg(test)]
    pub fn conversation_input_capture_reply(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        text: &str,
        reply: Option<ConversationReply>,
    ) -> Result<(ConversationInput, bool)> {
        self.capture_original(
            human,
            entry,
            binding,
            id,
            text,
            None,
            true,
            reply,
            None,
            None,
            None,
            Vec::new(),
        )
    }

    #[cfg(test)]
    pub fn conversation_voice_capture(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        voice: ConversationVoice,
        can_prepare: bool,
    ) -> Result<(ConversationInput, bool)> {
        voice.validate()?;
        if voice.transcription.is_some() {
            bail!("Transcription is produced only by the receiving adapter");
        }
        self.capture_original(
            human,
            entry,
            binding,
            id,
            "",
            Some(voice),
            can_prepare,
            None,
            None,
            None,
            None,
            Vec::new(),
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn conversation_voice_capture_reply(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        voice: ConversationVoice,
        can_prepare: bool,
        reply: Option<ConversationReply>,
        visual: Option<crate::visual::VisualSelection>,
        playback: Option<ConversationPlayback>,
        capture_questions: Option<std::collections::BTreeMap<String, String>>,
    ) -> Result<(ConversationInput, bool)> {
        self.conversation_voice_capture_files(
            human,
            entry,
            binding,
            id,
            voice,
            can_prepare,
            reply,
            visual,
            playback,
            capture_questions,
            Vec::new(),
            false,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn conversation_voice_capture_files(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        voice: ConversationVoice,
        can_prepare: bool,
        reply: Option<ConversationReply>,
        visual: Option<crate::visual::VisualSelection>,
        playback: Option<ConversationPlayback>,
        capture_questions: Option<std::collections::BTreeMap<String, String>>,
        files: Vec<crate::files::FileReference>,
        paired_actor: bool,
        portable: Option<&crate::interaction::MatrixDestination>,
        client: Option<crate::client_surface::ClientSurface>,
    ) -> Result<(ConversationInput, bool)> {
        voice.validate()?;
        if voice.transcription.is_some() {
            bail!("Transcription is receiving-owned");
        }
        // A Claude-served general prepares the paired clip as usual and then
        // admits its transcript through the selected Claude route.
        let route = match portable {
            Some(body) => {
                anyhow::ensure!(
                    paired_actor
                        && reply
                            .as_ref()
                            .is_none_or(|reply| !reply.routes_by_gateway()),
                    "The Claude route takes a paired voice original with context only"
                );
                Some(SelectedRoute::Portable(portable::Selection::claude(
                    body, binding,
                )?))
            }
            None => paired_actor.then_some(SelectedRoute::PairedOriginal),
        };
        self.capture_original_from(
            human,
            entry,
            binding,
            id,
            "",
            Some(voice),
            can_prepare,
            reply,
            visual,
            playback,
            capture_questions,
            files,
            None,
            None,
            route,
            client,
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn conversation_input_capture_visual(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        text: &str,
        reply: Option<ConversationReply>,
        visual: Option<crate::visual::VisualSelection>,
        playback: Option<ConversationPlayback>,
    ) -> Result<(ConversationInput, bool)> {
        self.capture_original(
            human,
            entry,
            binding,
            id,
            text,
            None,
            true,
            reply,
            visual,
            playback,
            None,
            Vec::new(),
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn conversation_input_capture_files(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        text: &str,
        reply: Option<ConversationReply>,
        visual: Option<crate::visual::VisualSelection>,
        playback: Option<ConversationPlayback>,
        files: Vec<crate::files::FileReference>,
        paired_actor: bool,
    ) -> Result<(ConversationInput, bool)> {
        self.conversation_input_capture_from(
            human,
            entry,
            binding,
            id,
            text,
            reply,
            visual,
            playback,
            files,
            paired_actor,
            None,
        )
    }

    /// The same, with the client it was written from: what is told of the new
    /// original (its stream event) has it from the first.
    #[allow(clippy::too_many_arguments)]
    pub fn conversation_input_capture_from(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        text: &str,
        reply: Option<ConversationReply>,
        visual: Option<crate::visual::VisualSelection>,
        playback: Option<ConversationPlayback>,
        files: Vec<crate::files::FileReference>,
        paired_actor: bool,
        client: Option<crate::client_surface::ClientSurface>,
    ) -> Result<(ConversationInput, bool)> {
        self.capture_original_from(
            human,
            entry,
            binding,
            id,
            text,
            None,
            true,
            reply,
            visual,
            playback,
            None,
            files,
            None,
            None,
            paired_actor.then_some(SelectedRoute::PairedOriginal),
            client,
        )
    }

    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn conversation_private_matrix_capture(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        text: &str,
        sender: &crate::interaction::MatrixDestination,
        recipient: &crate::interaction::MatrixDestination,
        host_access: bool,
        client: Option<crate::client_surface::ClientSurface>,
    ) -> Result<(ConversationInput, bool)> {
        use crate::interaction::MatrixDestination::Body;
        sender.validate()?;
        recipient.validate()?;
        anyhow::ensure!(
            matches!(sender, Body { .. })
                && matches!(recipient, Body { .. })
                && sender.being() == recipient.being()
                && sender != recipient
                && text.len() <= 16384,
            "Invalid private Matrix text or destination"
        );
        let thread_key =
            serde_json::to_vec(&("interaction.private-claude/v1", binding, sender, recipient))?;
        let selection = PrivateMatrixSelection {
            sender: sender.clone(),
            recipient: recipient.clone(),
            thread_id: Uuid::new_v5(&Uuid::NAMESPACE_OID, &thread_key).to_string(),
        };
        self.capture_original_from(
            human,
            entry,
            binding,
            id,
            text,
            None,
            true,
            None,
            None,
            None,
            None,
            Vec::new(),
            None,
            None,
            Some(SelectedRoute::Signed(selection, host_access)),
            client,
        )
    }

    pub(crate) fn conversation_input_projected_phase<'a>(
        &self,
        input: &'a ConversationInput,
    ) -> Result<&'a str> {
        if input.phase != "matrix_received" {
            return Ok(&input.phase);
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        projected_phase_on(&conn, input, &self.instance_id)
    }

    /// Reserve before invoking the native sender. Recovery observes uncertainty.
    pub(crate) fn conversation_private_matrix_claim(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let input = read_on(&tx, id, human)?;
        anyhow::ensure!(
            input.entry == entry && input.private_matrix.is_some(),
            "Private Matrix original differs from selection"
        );
        if input.phase != "retained" {
            return Ok(false);
        }
        eligible_binding_on(&tx, &input)?;
        let changed = tx.execute(
            "UPDATE conversation_inputs SET phase='sending' WHERE id=?1 AND human_id=?2 AND phase='retained' AND instance_id=?3",
            params![id, human, self.instance_id],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    pub(crate) fn conversation_private_matrix_finish_unsent(
        &self,
        input: &ConversationInput,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE conversation_inputs SET phase='retained_unsent' WHERE id=?1 AND human_id=?2 AND session_id=?3 AND phase='retained' AND instance_id=?4 AND json_extract(doc,'$.private_matrix') IS NOT NULL",
            params![input.id, input.human, input.session, self.instance_id],
        )?;
        Ok(())
    }

    pub(crate) fn conversation_private_matrix_record_origin(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        receipt: Option<PrivateMatrixOrigin>,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut input = read_on(&tx, id, human)?;
        anyhow::ensure!(
            input.entry == entry
                && input.private_matrix.is_some()
                && input.phase == "sending"
                && input.private_matrix_origin.is_none(),
            "Private Matrix original submission changed"
        );
        input.phase = if receipt.is_some() {
            "matrix_received"
        } else {
            "uncertain"
        }
        .into();
        input.private_matrix_origin = receipt;
        anyhow::ensure!(tx.execute(
            "UPDATE conversation_inputs SET phase=?1,doc=?2 WHERE id=?3 AND human_id=?4 AND phase='sending' AND instance_id=?5",
            params![input.phase, serde_json::to_string(&input)?, id, human, self.instance_id],
        )? == 1, "Private Matrix submission is no longer owned");
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn conversation_private_matrix_record_reply(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        reply: crate::store::WeOriginal,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut input = read_on(&tx, id, human)?;
        let selection = input
            .private_matrix
            .as_ref()
            .context("Private Matrix selection missing")?;
        anyhow::ensure!(
            input.entry == entry
                && input.phase == "matrix_received"
                && input.private_matrix_origin.is_some()
                && input.private_matrix_reply.is_none()
                && selection.thread_id == reply.thread_id
                && matches!(&selection.recipient, crate::interaction::MatrixDestination::Body { embodiment_id, .. }
                if embodiment_id == &reply.author),
            "Private Matrix reply differs from selection"
        );
        input.phase = "matrix_replied".into();
        input.private_matrix_reply = Some(reply);
        anyhow::ensure!(tx.execute(
            // A commission of the new core outlives the Gateway that sent it.
            "UPDATE conversation_inputs SET phase=?1,doc=?2 WHERE id=?3 AND human_id=?4 AND phase='matrix_received'
               AND (instance_id=?5 OR EXISTS(SELECT 1 FROM interaction_matrix_requests m
                 WHERE m.claude_input=?3 AND json_extract(m.submission,'$.conversation') IS NOT NULL))",
            params![input.phase, serde_json::to_string(&input)?, id, human, self.instance_id],
        )? == 1, "Private Matrix reply is no longer owned");
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn capture_original(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        text: &str,
        voice: Option<ConversationVoice>,
        can_prepare: bool,
        reply: Option<ConversationReply>,
        visual: Option<crate::visual::VisualSelection>,
        playback: Option<ConversationPlayback>,
        capture_questions: Option<std::collections::BTreeMap<String, String>>,
        files: Vec<crate::files::FileReference>,
    ) -> Result<(ConversationInput, bool)> {
        self.capture_original_mode(
            human,
            entry,
            binding,
            id,
            text,
            voice,
            can_prepare,
            reply,
            visual,
            playback,
            capture_questions,
            files,
            None,
            None,
            None,
        )
    }

    pub fn conversation_tribu_capture(
        &self,
        human: i64,
        entry: SessionKey,
        source: crate::interaction::TribuSource,
        max_pending: usize,
    ) -> Result<(ConversationInput, bool)> {
        source.validate(human)?;
        let id = source.input_id(entry);
        let text = source.record["text"]
            .as_str()
            .context("Missing Tribu text")?
            .to_string();
        let binding = {
            let conn = self.conn.lock().expect("store mutex poisoned");
            let (session, _) = super::presentation::entry_on(&conn, human, entry)?;
            super::presentation::entry_binding(&conn, human, entry, session)?
        };
        self.capture_original_mode(
            human,
            entry,
            &binding,
            &id,
            &text,
            None,
            true,
            None,
            None,
            None,
            None,
            Vec::new(),
            None,
            Some((source, max_pending)),
            None,
        )
    }

    /// Preserve a completed foreground transcript without starting native work.
    /// A later, separately admitted formulation must retain these exact sources.
    #[allow(clippy::too_many_arguments)]
    pub fn conversation_foreground_capture(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        text: &str,
        dialogue_id: &str,
        capture_questions: Option<std::collections::BTreeMap<String, String>>,
    ) -> Result<(ConversationInput, bool)> {
        if Uuid::parse_str(dialogue_id)
            .ok()
            .is_none_or(|v| v.to_string() != dialogue_id)
        {
            bail!("Invalid foreground dialogue identity");
        }
        self.capture_original_mode(
            human,
            entry,
            binding,
            id,
            text,
            None,
            true,
            None,
            None,
            None,
            capture_questions,
            Vec::new(),
            Some(dialogue_id.into()),
            None,
            None,
        )
    }

    /// Foreground audio uses the existing source-bound completed-transcript reader,
    /// but completion retains conversation instead of dispatching native work.
    #[allow(clippy::too_many_arguments)]
    pub fn conversation_foreground_voice_capture(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        voice: ConversationVoice,
        can_prepare: bool,
        dialogue_id: &str,
        capture_questions: Option<std::collections::BTreeMap<String, String>>,
    ) -> Result<(ConversationInput, bool)> {
        if Uuid::parse_str(dialogue_id)
            .ok()
            .is_none_or(|v| v.to_string() != dialogue_id)
        {
            bail!("Invalid foreground dialogue identity");
        }
        voice.validate()?;
        if voice.transcription.is_some() {
            bail!("Transcription is receiving-owned");
        }
        self.capture_original_mode(
            human,
            entry,
            binding,
            id,
            "",
            Some(voice),
            can_prepare,
            None,
            None,
            None,
            capture_questions,
            Vec::new(),
            Some(dialogue_id.into()),
            None,
            None,
        )
    }

    /// Admit one immutable formulation directly to the integrator, never a
    /// voice-selected worker. Exact retries observe; uncertain work is not replayed.
    #[allow(clippy::too_many_arguments)]
    pub fn conversation_foreground_delegate(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        intent_id: &str,
        formulation: &str,
        source_ids: &[String],
    ) -> Result<(ConversationInput, bool)> {
        self.foreground_delegate_on(
            human,
            entry,
            binding,
            id,
            intent_id,
            formulation,
            source_ids,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn conversation_foreground_live_delegate(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        intent_id: &str,
        formulation: &str,
        source_ids: &[String],
        text: &str,
        proof: crate::voice::PublicLiveWindow,
    ) -> Result<(ConversationInput, bool)> {
        use sha2::{Digest, Sha256};
        if text.trim().is_empty()
            || text.contains('\0')
            || text.len() > 65536
            || format!("{:x}", Sha256::digest(text.as_bytes())) != proof.text_sha256
        {
            bail!("Invalid grouped Live input language");
        }
        self.foreground_delegate_on(
            human,
            entry,
            binding,
            id,
            intent_id,
            formulation,
            source_ids,
            Some((text, proof)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn foreground_delegate_on(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        intent_id: &str,
        formulation: &str,
        source_ids: &[String],
        live: Option<(&str, crate::voice::PublicLiveWindow)>,
    ) -> Result<(ConversationInput, bool)> {
        use sha2::{Digest, Sha256};
        if Uuid::parse_str(intent_id)
            .ok()
            .is_none_or(|v| v.to_string() != intent_id)
            || formulation.trim().is_empty()
            || formulation.len() > 8192
            || formulation.contains('\0')
            || source_ids.is_empty()
            || source_ids.len() > if live.is_some() { 32 } else { 8 }
            || source_ids
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                != source_ids.len()
            || !source_ids.iter().any(|source| source == id)
        {
            bail!("Invalid bounded foreground formulation");
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (session, native) = super::presentation::entry_on(&tx, human, entry)?;
        if binding != super::presentation::entry_binding(&tx, human, entry, session)? {
            bail!("Selected conversation changed before foreground delegation");
        }
        let mut input = read_on(&tx, id, human)?;
        if input.entry != entry || input.session != session || input.native != native {
            bail!("Foreground original belongs to another conversation");
        }
        if let Some(old) = &input.foreground_delegation {
            let mut selected = source_ids.to_vec();
            selected.sort();
            let mut retained = old.sources.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
            retained.sort();
            if old.intent_id != intent_id
                || old.formulation != formulation
                || selected != retained
                || old.live_window.as_ref() != live.as_ref().map(|(_, proof)| proof)
            {
                bail!("Foreground delegation identity is immutable");
            }
            return Ok((input, false));
        }
        let dialogue = input
            .foreground_dialogue
            .clone()
            .context("Not a foreground original")?;
        if let Some((text, proof)) = &live {
            if input.phase != "foreground_captured"
                || proof.dialogue != dialogue
                || !input.text.is_empty()
                || input
                    .voice
                    .as_ref()
                    .is_none_or(|v| v.transcription.is_some() || v.capture_stop.is_some())
            {
                bail!("Live window needs an uninterpreted retained acoustic root");
            }
            let overlap:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM conversation_inputs WHERE human_id=?1 AND session_id=?2 AND json_extract(doc,'$.foreground_dialogue')=?3 AND json_extract(doc,'$.foreground_delegation.live_window.journal_revision')=?4 AND json_extract(doc,'$.foreground_delegation.live_window.journal_from')<?5 AND json_extract(doc,'$.foreground_delegation.live_window.journal_after')>?6)",params![human,session,dialogue,proof.journal_revision,proof.journal_after,proof.journal_from],|r|r.get(0))?;
            if overlap {
                bail!("Live input window already belongs to another work intent");
            }
            input.text = (*text).into();
            input.voice.as_mut().unwrap().preserve_original = Some(true);
        } else if input.phase != "foreground" {
            bail!("Foreground original already has an admission outcome");
        }
        eligible_binding_on(&tx, &input)?;
        let duplicate:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM conversation_inputs WHERE json_extract(doc,'$.foreground_delegation.intent_id')=?1)",[intent_id],|r|r.get(0))?;
        if duplicate {
            bail!("Foreground delegation identity is already retained");
        }
        let mut sources = Vec::new();
        let mut size = 0;
        for source_id in source_ids {
            let mut original = if live.is_some() && source_id == id {
                input.clone()
            } else {
                read_on(&tx, source_id, human)?
            };
            eligible_binding_on(&tx, &original)?;
            if live.is_some() {
                if original.phase != "foreground_captured"
                    || original
                        .voice
                        .as_ref()
                        .is_none_or(|v| v.transcription.is_some() || v.capture_stop.is_some())
                    || (source_id != id && !original.text.is_empty())
                {
                    bail!("Live acoustic group cannot replace an existing interpretation");
                }
                original.voice.as_mut().unwrap().preserve_original = Some(true);
                if source_id != id {
                    tx.execute(
                        "UPDATE conversation_inputs SET doc=?1 WHERE id=?2 AND human_id=?3",
                        params![serde_json::to_string(&original)?, source_id, human],
                    )?;
                }
            }
            if original.entry != entry
                || original.session != session
                || original.native != native
                || original.foreground_dialogue.as_ref() != Some(&dialogue)
            {
                bail!("Foreground source crosses dialogue or original ownership");
            }
            size += original.text.len();
            if size > 65536 {
                bail!("Foreground source context exceeds bound");
            }
            let order:i64=tx.query_row("SELECT id FROM original_ingress_order WHERE channel='conversation' AND event_id=?1",[source_id],|r|r.get(0))?;
            sources.push(ForegroundSource {
                id: original.id,
                capture_order: order,
                text_sha256: format!("{:x}", Sha256::digest(original.text.as_bytes())),
                text: original.text,
                voice: original.voice,
                question_versions: original.question_versions,
            });
        }
        sources.sort_by_key(|source| source.capture_order);
        let latest:Option<String>=tx.query_row("SELECT x.id FROM conversation_inputs x JOIN original_ingress_order o ON o.channel='conversation' AND o.event_id=x.id WHERE x.human_id=?1 AND x.session_id=?2 AND json_extract(x.doc,'$.foreground_dialogue')=?3 ORDER BY o.id DESC LIMIT 1",params![human,session,dialogue],|r|r.get(0)).optional()?;
        if sources.last().is_none_or(|source| source.id != id) || latest.as_deref() != Some(id) {
            bail!("Foreground delegation must include the latest captured correction as its root");
        }
        input.foreground_delegation = Some(ForegroundDelegation {
            intent_id: intent_id.into(),
            dialogue_id: dialogue,
            formulation: formulation.into(),
            sources,
            live_window: live.map(|(_, proof)| proof),
        });
        input.phase = "queued".into();
        let doc = serde_json::to_string(&input)?;
        // Keep the full retained outcome below the existing256KiB owner reply
        // limit, including JSON escaping, rather than only counting raw text.
        if doc.len() > 192 * 1024 {
            bail!("Encoded foreground source context exceeds owner reply bound");
        }
        select_return_on(&tx, human, &input.native, &input.id)?;
        let expected_phase = if input
            .foreground_delegation
            .as_ref()
            .unwrap()
            .live_window
            .is_some()
        {
            "foreground_captured"
        } else {
            "foreground"
        };
        let changed=tx.execute("UPDATE conversation_inputs SET phase='queued',doc=?1,instance_id=?2 WHERE id=?3 AND human_id=?4 AND phase=?5",params![doc,self.instance_id,id,human,expected_phase])?;
        if changed != 1 {
            bail!("Foreground delegation admission changed");
        }
        tx.commit()?;
        Ok((input, true))
    }

    #[allow(clippy::too_many_arguments)]
    fn capture_original_mode(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        text: &str,
        voice: Option<ConversationVoice>,
        can_prepare: bool,
        reply: Option<ConversationReply>,
        visual: Option<crate::visual::VisualSelection>,
        playback: Option<ConversationPlayback>,
        capture_questions: Option<std::collections::BTreeMap<String, String>>,
        files: Vec<crate::files::FileReference>,
        foreground_dialogue: Option<String>,
        tribu: Option<(crate::interaction::TribuSource, usize)>,
        portable_route: Option<SelectedRoute>,
    ) -> Result<(ConversationInput, bool)> {
        self.capture_original_from(
            human,
            entry,
            binding,
            id,
            text,
            voice,
            can_prepare,
            reply,
            visual,
            playback,
            capture_questions,
            files,
            foreground_dialogue,
            tribu,
            portable_route,
            None,
        )
    }

    /// The same, with where it comes from: that is kept with a new original, in the same act, and an
    /// identical retry from elsewhere never adds or changes it.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn capture_original_from(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        text: &str,
        voice: Option<ConversationVoice>,
        can_prepare: bool,
        reply: Option<ConversationReply>,
        visual: Option<crate::visual::VisualSelection>,
        playback: Option<ConversationPlayback>,
        capture_questions: Option<std::collections::BTreeMap<String, String>>,
        files: Vec<crate::files::FileReference>,
        foreground_dialogue: Option<String>,
        tribu: Option<(crate::interaction::TribuSource, usize)>,
        portable_route: Option<SelectedRoute>,
        client: Option<crate::client_surface::ClientSurface>,
    ) -> Result<(ConversationInput, bool)> {
        let (private_matrix, private_matrix_host_access, portable, paired_actor) =
            match portable_route {
                Some(SelectedRoute::Signed(selection, access)) => {
                    (Some(selection), access, None, access)
                }
                Some(SelectedRoute::Portable(selection)) => (None, false, Some(selection), true),
                Some(SelectedRoute::PairedOriginal) => (None, false, None, true),
                None => (None, false, None, false),
            };
        if let Some((source, max_pending)) = &tribu {
            source.validate(human)?;
            if source.input_id(entry) != id
                || source.record["text"] != text
                || !(1..=100).contains(max_pending)
                || voice.is_some()
                || foreground_dialogue.is_some()
            {
                bail!("Tribu source does not match the exact original");
            }
        }
        if Uuid::parse_str(id)
            .ok()
            .is_none_or(|uuid| uuid.to_string() != id)
            || voice.is_none() && text.trim().is_empty() && files.is_empty()
            || text.len() > 32 * 1024
            || text.contains('\0')
        {
            bail!("Invalid bounded conversation input");
        }
        if let Some(value) = &playback {
            value.validate()?;
        }
        if let Some(versions) = &capture_questions {
            if (voice.is_none() && foreground_dialogue.is_none())
                || versions.len() > 32
                || versions.iter().any(|(id, version)| {
                    id.len() != 32
                        || version.len() != 64
                        || !id
                            .bytes()
                            .chain(version.bytes())
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
            {
                bail!("Invalid bounded capture question restriction");
            }
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (session, native) = super::presentation::entry_on(&tx, human, entry)?;
        if binding != super::presentation::entry_binding(&tx, human, entry, session)? {
            bail!("Selected conversation changed before input capture");
        }
        let existing: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM conversation_inputs WHERE id=?1)",
            [id],
            |r| r.get(0),
        )?;
        if existing {
            let input = read_on(&tx, id, human)?;
            if input.entry != entry
                || input.tribu_source.as_ref() != tribu.as_ref().map(|(s, _)| s)
                || !input.same_selected_route(
                    private_matrix.as_ref(),
                    private_matrix_host_access,
                    portable.as_ref(),
                )
                || input.foreground_dialogue != foreground_dialogue
                || input.visual != visual
                || input.files != files
                || input.reply != reply
                || input.playback != playback
                || input.capture_questions != capture_questions
                || match (&input.voice, &voice) {
                    (None, None) => input.text != text,
                    (Some(a), Some(b)) => {
                        // A running ASR worker already holds the original policy.
                        // Never pretend that an exact retry can upgrade it.
                        (b.preserve_original == Some(true) && a.preserve_original != Some(true))
                            || a.audio_sha256 != b.audio_sha256
                            || a.mime != b.mime
                            || a.capture_stop != b.capture_stop
                            || a.transcription_profile != b.transcription_profile
                            || a.avatar_interrupt != b.avatar_interrupt
                    }
                    _ => true,
                }
            {
                bail!("Original conversation input identity is immutable");
            }
            return Ok((input, false));
        }
        if let Some((_, max_pending)) = &tribu {
            let pending: usize = tx.query_row(
                "SELECT count(*) FROM conversation_inputs WHERE session_id=?1 AND json_extract(doc,'$.tribu_source') IS NOT NULL AND retired=0 AND (phase IN ('retained','queued','sending','steering','awaiting_target','uncertain') OR (phase='routed' AND EXISTS(SELECT 1 FROM interaction_instructions i WHERE i.id=json_extract(conversation_inputs.doc,'$.routing.instruction') AND i.phase IN ('queued','submitting','steering','uncertain','retained_unsent'))))",
                [session], |r| r.get(0))?;
            if pending >= *max_pending {
                bail!("Tribu ingress pending bound reached");
            }
        }
        if let Some(reference) = visual.as_ref() {
            reference.validate(true)?;
            crate::visual::attachments(
                std::path::Path::new(tx.path().context("Image storage unavailable")?),
                Some(reference),
            )?;
        }
        crate::files::attachments(
            std::path::Path::new(tx.path().context("File storage unavailable")?),
            &files,
        )?;
        let question_override = voice.is_none()
            && crate::interaction::explicit_selector(text).is_some()
            && reply
                .as_ref()
                .is_some_and(|r| r.source.starts_with("request:"));
        let focus =
            if let Some(context) = reply.as_ref().filter(|r| r.context_only) {
                context.validate_context()?;
                // Device metadata is not authority. Preserve a well-formed stale
                // hint without blocking a new human message or selecting a target.
                super::conversation_routing::reply_on(&tx, human, entry, context, &|k| {
                    Ok(self.moved(k))
                })
                .ok()
            } else if question_override {
                None
            } else {
                reply
                    .as_ref()
                    .map(|r| {
                        super::conversation_routing::reply_on(&tx, human, entry, r, &|k| {
                            Ok(self.moved(k))
                        })
                    })
                    .transpose()?
            };
        let reply_text_sha256 = if paired_actor {
            reply
                .as_ref()
                .filter(|reply| reply.portable_quote_candidate())
                .map(|reply| super::presentation::source_on(&tx, human, entry, &reply.source))
                .transpose()?
                .flatten()
                .filter(|source| {
                    source["kind"] == "worker_result"
                        && reply
                            .as_ref()
                            .is_some_and(|reply| source["revision"] == reply.revision)
                })
                .and_then(|source| source["text_sha256"].as_str().map(ToOwned::to_owned))
        } else {
            None
        };
        let mut question_versions =
            super::conversation_requests::capture_questions_on(&tx, human, entry)?;
        if let Some(limit) = &capture_questions {
            // Snapshot current server-owned versions, then only remove entries.
            // A device hint cannot add another scope or authorize an answer.
            question_versions.retain(|id, version| limit.get(id) == Some(&*version));
        }
        let tribu_paused = tribu.is_some() && super::tribu::paused_on(&tx, entry)?;
        let mut input = ConversationInput {
            id: id.into(),
            human,
            entry,
            session,
            native,
            epoch: super::stopping::admission_epoch_on(&tx, entry)?,
            text: text.into(),
            private_matrix,
            portable,
            private_matrix_host_access,
            paired_actor,
            native_input_accepted: false,
            private_matrix_origin: None,
            private_matrix_reply: None,
            tribu_source: tribu.map(|(source, _)| source),
            foreground_dialogue: foreground_dialogue.clone(),
            foreground_delegation: None,
            visual,
            files,
            question_versions: Some(question_versions),
            capture_questions,
            voice: voice.clone(),
            voice_failure: None,
            voice_failure_cause: None,
            reply,
            reply_text_sha256,
            playback,
            focus,
            routing: None,
            client,
            phase: if foreground_dialogue.is_some() && voice.is_none() {
                "foreground"
            } else if tribu_paused
                || !can_prepare
                || super::stopping::fenced_on(&tx, entry)?
                || super::maintenance_writer_held_on(&tx, entry)?
            {
                if foreground_dialogue.is_some() && voice.is_some() {
                    "foreground_captured"
                } else {
                    "retained_unsent"
                }
            } else if voice.as_ref().is_some_and(|v| v.transcription.is_none()) {
                // A voice original captured with its committed transcript
                // (portable Telegram voice) is ready; it never prepares again.
                "preparing"
            } else {
                "retained"
            }
            .into(),
            subscription_limit: None,
            local_turn: None,
            retired: false,
        };
        tx.execute(
            "INSERT INTO original_ingress_order(channel,event_id) VALUES('conversation',?1)",
            [&input.id],
        )?;
        if let Some((reply, publication)) = input.reply.as_ref().and_then(|reply| {
            reply
                .handoff_question()
                .map(|publication| (reply, publication))
        }) {
            anyhow::ensure!(
                input.paired_actor
                    && input.phase == "retained"
                    && input.voice.is_none()
                    && input.files.is_empty()
                    && input.visual.is_none()
                    && crate::interaction::explicit_selector(&input.text).is_none(),
                "The selected handoff question requires a paired text reply"
            );
            use super::session_requests::acknowledgements::{
                ClarificationReceipt, clarification_binding_on, record_clarification_on,
            };
            let selected =
                clarification_binding_on(&tx, human, publication, Some(&reply.revision))?
                    .context("Selected handoff question is unavailable")?;
            anyhow::ensure!(
                record_clarification_on(
                    &tx,
                    &selected,
                    human,
                    "conversation",
                    &input.id,
                    &input.text,
                    &self.instance_id,
                )? == ClarificationReceipt::Saved,
                "The selected handoff question is closed"
            );
            input.phase = "answered".into();
        }
        tx.execute("INSERT INTO conversation_inputs(id,human_id,session_id,native_thread,phase,doc,instance_id,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",params![input.id,human,session,input.native,input.phase,serde_json::to_string(&input)?,self.instance_id,now_string()])?;
        tx.commit()?;
        Ok((input, true))
    }

    /// Explicit recovery claims only a failed original, preserving ingress order.
    pub fn conversation_voice_resume(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
    ) -> Result<(ConversationInput, bool)> {
        self.voice_claim(human, entry, binding, id, None)
    }

    /// The person asked for a new transcription of exactly this clip, after the
    /// failure they saw: `asked`, how many they had asked for then. The claim
    /// consumes it, so the same request again starts nothing, also after that
    /// attempt failed. What the earlier attempt left is kept in the audit.
    pub fn conversation_voice_again(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        audio_sha256: &str,
        asked: u32,
    ) -> Result<(ConversationInput, bool)> {
        self.voice_claim(human, entry, binding, id, Some((audio_sha256, asked)))
    }

    /// Why this failed clip is not offered a new transcription, if it is not.
    pub fn conversation_voice_again_refusal(
        &self,
        input: &ConversationInput,
    ) -> Result<Option<&'static str>> {
        voice_again_refusal_on(&self.conn.lock().expect("store mutex poisoned"), input)
    }

    /// How many new transcriptions the person asked for, of each of these clips
    /// that has any.
    pub fn conversation_voice_asked(&self, ids: &[&str]) -> Result<HashMap<String, u32>> {
        voice_asked_on(&self.conn.lock().expect("store mutex poisoned"), ids)
    }

    fn voice_claim(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        again: Option<(&str, u32)>,
    ) -> Result<(ConversationInput, bool)> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (session, _) = super::presentation::entry_on(&tx, human, entry)?;
        if binding != super::presentation::entry_binding(&tx, human, entry, session)? {
            bail!("Entry changed before voice recovery");
        }
        let mut input = read_on(&tx, id, human)?;
        if let Some((audio_sha256, asked)) = again {
            if input.entry != entry
                || input
                    .voice
                    .as_ref()
                    .is_none_or(|v| v.audio_sha256 != audio_sha256)
            {
                bail!("A new transcription requires the same voice original");
            }
            if voice_asked_on(&tx, &[id])?.get(id).copied().unwrap_or(0) != asked
                || voice_again_refusal_on(&tx, &input)?.is_some()
            {
                return Ok((input, false));
            }
            // Asked now: a Stop of before this request does not hold it.
            input.epoch = super::stopping::admission_epoch_on(&tx, entry)?;
            let asked = asked.saturating_add(1);
            tx.execute(
                "INSERT INTO audit_log(actor_user_id,action,details_json,created_at)
                 VALUES(?1,'conversation_voice_again',?2,?3)",
                params![
                    human,
                    serde_json::json!({"original":id,"audio_sha256":audio_sha256,"asked":asked,
                        "earlier_failure":input.voice_failure.take(),
                        "earlier_cause":input.voice_failure_cause.take()})
                    .to_string(),
                    now_string()
                ],
            )?;
        }
        eligible_binding_on(&tx, &input)?;
        if input.entry != entry
            || input.session != session
            || input
                .voice
                .as_ref()
                .is_none_or(|v| v.transcription.is_some())
        {
            bail!("Recovery requires the same untranscribed voice original");
        }
        let can_resume = input.phase == "preparation_unconfirmed"
            || input.phase == "foreground_captured" && input.foreground_dialogue.is_some();
        if !can_resume {
            return Ok((input, false));
        }
        input.phase = "preparing".into();
        let changed=tx.execute("UPDATE conversation_inputs SET doc=?1,phase='preparing',instance_id=?2 WHERE id=?3 AND human_id=?4 AND phase IN ('preparation_unconfirmed','foreground_captured')",params![serde_json::to_string(&input)?,self.instance_id,id,human])?;
        tx.commit()?;
        Ok((input, changed == 1))
    }

    pub fn conversation_voice_validate(&self, human: i64, id: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let input = read_on(&conn, id, human)?;
        eligible_binding_on(&conn, &input)?;
        if input.phase != "preparing" || input.voice.is_none() {
            bail!("Voice capture is not pending preparation");
        }
        Ok(())
    }
    pub fn conversation_voice_commit(
        &self,
        human: i64,
        id: &str,
        text: &str,
        mut proof: crate::voice::TranscriptSource,
    ) -> Result<ConversationInput> {
        if text.trim().is_empty() || text.len() > 16000 || text.contains('\0') {
            bail!("Invalid final voice interpretation");
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let mut input = read_on(&tx, id, human)?;
        eligible_binding_on(&tx, &input)?;
        let voice = input.voice.as_mut().context("Missing voice source")?;
        if input.phase != "preparing"
            || proof.capture_id.as_deref() != Some(id)
            || proof.telegram_file_id.is_some()
            || voice.audio_sha256 != proof.audio_sha256
            || voice.transcription.is_some()
        {
            bail!("Voice interpretation no longer matches this pending capture");
        }
        proof.capture_stop = voice.capture_stop.clone();
        voice.transcription = Some(proof);
        input.text = text.into();
        input.phase = if input.foreground_dialogue.is_some() {
            "foreground"
        } else {
            "retained"
        }
        .into();
        let changed=tx.execute("UPDATE conversation_inputs SET doc=?1,phase=?5 WHERE id=?2 AND human_id=?3 AND phase='preparing' AND instance_id=?4",params![serde_json::to_string(&input)?,id,human,self.instance_id,input.phase])?;
        if changed != 1 {
            bail!("Voice preparation instance changed");
        }
        tx.commit()?;
        Ok(input)
    }
    /// Commit a completed owner-attested public interpretation to its existing
    /// held acoustic original. This transaction never prepares ASR or work.
    #[allow(clippy::too_many_arguments)]
    pub fn conversation_foreground_interpretation(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        dialogue: &str,
        text: &str,
        proof: crate::voice::TranscriptSource,
    ) -> Result<(ConversationInput, bool)> {
        if text.trim().is_empty()
            || text.len() > 16000
            || text.contains('\0')
            || proof.actual_transcriber.as_deref() != Some("gpt-transcribe")
            || proof.capture_id.as_deref() != Some(id)
            || proof.telegram_file_id.is_some()
            || proof.capture_stop.is_some()
            || proof.audio_millis == 0
            || proof.audio_millis > 120000
        {
            bail!("Invalid source-bound public voice interpretation");
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (session, _) = super::presentation::entry_on(&tx, human, entry)?;
        if binding != super::presentation::entry_binding(&tx, human, entry, session)? {
            bail!("Entry changed before public interpretation");
        }
        let mut input = read_on(&tx, id, human)?;
        eligible_binding_on(&tx, &input)?;
        let voice = input.voice.as_mut().context("Missing acoustic original")?;
        if input.entry != entry
            || input.session != session
            || input.foreground_dialogue.as_deref() != Some(dialogue)
            || voice.audio_sha256 != proof.audio_sha256
            || voice.capture_stop.is_some()
        {
            bail!("Public interpretation belongs to another acoustic source");
        }
        if let Some(previous) = &voice.transcription {
            if input.text == text
                && previous.actual_transcriber == proof.actual_transcriber
                && previous.capture_id == proof.capture_id
                && previous.audio_millis == proof.audio_millis
            {
                return Ok((input, false));
            }
            bail!("A committed interpretation cannot be replaced");
        }
        if input.phase != "foreground_captured" || input.foreground_delegation.is_some() {
            bail!("Public interpretation requires an unprepared held foreground original");
        }
        // A public interpretation is a derivative, not permission to discard
        // its acoustic original. Reuse the existing bounded archive hold; a
        // status/list read must not remove it without a matching archive receipt.
        voice.preserve_original = Some(true);
        voice.transcription = Some(proof);
        input.text = text.into();
        input.phase = "foreground".into();
        let changed = tx.execute(
            "UPDATE conversation_inputs SET doc=?1,phase='foreground',instance_id=?2 WHERE id=?3 AND human_id=?4 AND phase='foreground_captured'",
            params![serde_json::to_string(&input)?, self.instance_id, id, human],
        )?;
        if changed != 1 {
            bail!("Held acoustic original changed before interpretation commit");
        }
        tx.commit()?;
        Ok((input, true))
    }

    #[cfg(test)]
    pub fn conversation_voice_fail(&self, human: i64, id: &str) -> Result<()> {
        self.conversation_voice_fail_diagnostic(
            human,
            id,
            &crate::voice::VoiceFailureDiagnostic {
                stage: crate::voice::VoiceFailureStage::Unclassified,
                interrupted: false,
                completed_only: false,
            },
            None,
        )
    }

    pub fn conversation_voice_fail_diagnostic(
        &self,
        human: i64,
        id: &str,
        diagnostic: &crate::voice::VoiceFailureDiagnostic,
        cause: Option<&crate::voice::VoiceFailureCause>,
    ) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute("UPDATE conversation_inputs SET doc=CASE WHEN json_type(doc,'$.voice_failure') IS NULL THEN json_patch(doc,json_object('voice_failure',json(?4),'voice_failure_cause',json(?5))) ELSE doc END,phase=CASE WHEN phase='preparing' THEN 'preparation_unconfirmed' WHEN phase IN ('retained','queued') THEN 'retained_unsent' ELSE phase END WHERE id=?1 AND human_id=?2 AND phase IN ('preparing','retained','queued','retained_unsent','uncertain') AND instance_id=?3",params![id,human,self.instance_id,serde_json::to_string(diagnostic)?,serde_json::to_string(&cause)?])?;
        Ok(())
    }

    /// The person's clips captured since then whose words could not be written
    /// down, also because a restart interrupted it, or whose transcription never
    /// began (`retained_unsent`), and when each was captured.
    pub(crate) fn conversation_voice_unwritten(
        &self,
        human: i64,
        since: &str,
    ) -> Result<Vec<(ConversationInput, String)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let clips = conn
            .prepare(
                "SELECT id,created_at FROM conversation_inputs
                 WHERE human_id=?1 AND phase IN ('preparation_unconfirmed','retained_unsent')
                   AND created_at>=?2 AND json_extract(doc,'$.voice') IS NOT NULL
                   AND json_extract(doc,'$.voice.transcription') IS NULL
                 ORDER BY created_at",
            )?
            .query_map(params![human, since], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
        clips
            .into_iter()
            .map(|(id, at)| Ok((read_on(&conn, &id, human)?, at)))
            .collect()
    }

    pub fn conversation_input_read(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
    ) -> Result<ConversationInput> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        // Owners may inspect a retained old binding, but cannot dispatch it.
        let (session, _) = super::presentation::entry_on(&conn, human, entry)?;
        let input = read_on(&conn, id, human)?;
        if input.entry != entry || input.session != session {
            bail!("Input belongs to another conversation");
        }
        Ok(input)
    }

    /// Trace an owned original through immutable controller instructions/results.
    /// This read does not prepare, transmit, retry or synthesize anything.
    pub fn conversation_input_trace(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
    ) -> Result<serde_json::Value> {
        self.conversation_input_trace_selected(human, entry, id, None, 0, None)
    }

    /// Select the current durable half of a single explicit routed execution.
    /// A persisted running row alone is not proof that the owner is still executing.
    pub(crate) fn conversation_active_route(
        &self,
        human: i64,
        entry: SessionKey,
        original: &str,
        instruction: &str,
        target: SessionKey,
    ) -> Result<Option<crate::interaction::Instruction>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let input = read_on(&conn, original, human)?;
        let Some(route) = input.routing.as_ref() else {
            return Ok(None);
        };
        if input.entry != entry
            || input.phase != "routed"
            || !matches!(
                route.selection.as_str(),
                "explicit_selector" | "reply" | "session_destination"
            )
            || route.instruction.as_deref() != Some(instruction)
            || route.target != target
            || eligible_on(&conn, &input).is_err()
        {
            return Ok(None);
        }
        let raw: Option<String> = conn
            .query_row(
                "SELECT i.doc FROM interaction_instructions i
                 JOIN interaction_sources o ON o.id=i.input_id
                 JOIN sessions s ON s.id=i.session_id
                 JOIN users u ON u.tg_user_id=s.creator_user_id
                 JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn')
                 JOIN native_collections c ON c.local_turn=t.id
                 WHERE i.id=?1 AND i.phase='accepted'
                 AND o.channel='conversation' AND o.human_id=?2 AND o.event_id=?3
                 AND o.origin_chat=?4 AND o.origin_thread=?5
                 AND s.id=?6 AND s.chat_id=?7 AND s.thread_id=?8
                 AND s.creator_user_id=?2 AND u.allowed=1 AND s.force_fresh_thread=0
                 AND t.session_id=s.id AND t.from_user_id=?2 AND t.status='running'
                 AND t.completed_at IS NULL AND t.native_thread_id=s.codex_thread_id
                 AND t.native_thread_id=json_extract(i.doc,'$.native_thread')
                 AND c.first_turn=json_extract(i.doc,'$.native_turn') AND c.first_turn<>''
                 AND c.phase IN ('open','boundary')
                 AND NOT EXISTS(
                     SELECT 1 FROM interaction_instructions sibling
                     WHERE sibling.input_id=o.id AND sibling.id<>i.id
                 )",
                params![
                    instruction,
                    human,
                    original,
                    entry.chat_id,
                    entry.thread_id,
                    route.session,
                    target.chat_id,
                    target.thread_id
                ],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        let active: crate::interaction::Instruction = serde_json::from_str(&raw)?;
        let epoch = super::stopping::admission_epoch_on(&conn, target)?;
        if active.id != instruction
            || active.target != target
            || active.target_session != route.session
            || active.human_id != human
            || active.local_turn.is_none_or(|local| local <= 0)
            || active.admission_epoch.as_deref() != Some(epoch.as_str())
            || super::stopping::fenced_on(&conn, target)?
            || super::maintenance_writer_held_on(&conn, target)?
        {
            return Ok(None);
        }
        Ok(Some(active))
    }

    /// Continue one original's exact instruction results, without scanning other work.
    pub fn conversation_input_trace_results(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        instruction: &str,
        before: i64,
    ) -> Result<serde_json::Value> {
        if before < 0 {
            bail!("Invalid trace result cursor");
        }
        self.conversation_input_trace_selected(human, entry, id, Some(instruction), before, None)
    }

    /// Revalidate an older result association directly, independent of page position.
    pub fn conversation_input_trace_result(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        source: &str,
    ) -> Result<serde_json::Value> {
        let delivery = source
            .strip_prefix("delivery:")
            .context("Select a canonical delivery")?;
        Uuid::parse_str(delivery)?;
        self.conversation_input_trace_selected(human, entry, id, None, 0, Some(delivery))
    }

    fn conversation_input_trace_selected(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        selected_instruction: Option<&str>,
        before: i64,
        selected_delivery: Option<&str>,
    ) -> Result<serde_json::Value> {
        use crate::interaction::{Delivery, Instruction};
        use serde_json::json;
        let answer = self.conversation_answer_receipt(human, entry, id)?;
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, native) = super::presentation::entry_on(&conn, human, entry)?;
        let original = trace_original_on(&conn, human, entry, id)?;
        let mut query = conn.prepare(
            "SELECT i.doc,i.phase,coalesce(s.creator_user_id=?1 AND u.allowed=1,0)
             FROM interaction_sources o JOIN interaction_instructions i ON i.input_id=o.id
             LEFT JOIN sessions s ON s.id=i.session_id
             LEFT JOIN users u ON u.tg_user_id=s.creator_user_id
             WHERE o.human_id=?1 AND o.event_id=?2
               AND NOT EXISTS (SELECT 1 FROM interaction_direct_parents p WHERE p.instruction=i.id)
               AND ((?3='conversation' AND o.channel='conversation') OR
                    (?3='telegram' AND o.channel LIKE 'telegram:%' AND o.update_id=?4 AND o.origin_chat=?5 AND o.origin_thread=?6))
             ORDER BY i.sequence LIMIT 6",
        )?;
        let rows = query
            .query_map(
                params![
                    human,
                    original["source_event"].as_str(),
                    original["channel_kind"].as_str(),
                    original["update_id"].as_i64(),
                    entry.chat_id,
                    original["origin_thread"]
                        .as_i64()
                        .unwrap_or(entry.thread_id)
                ],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, bool>(2)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if rows.len() > 5 {
            bail!("Trace exceeds selected destination bound");
        }
        let mut routes = Vec::new();
        let mut result_budget = 24_000;
        for (raw, phase, available) in rows {
            let instruction: Instruction = serde_json::from_str(&raw)?;
            if selected_instruction.is_some_and(|selected| selected != instruction.id) {
                continue;
            }
            if instruction.human_id != human {
                bail!("Trace instruction owner changed");
            }
            let mut results = Vec::new();
            let mut more_results = false;
            let mut result_cursor = None;
            if available {
                let mut deliveries = conn.prepare(
                    "SELECT DISTINCT d.rowid,d.doc,d.phase FROM interaction_request_links l
                     JOIN interaction_delivery_requests links ON links.request_id=l.request_id
                     JOIN interaction_deliveries d ON d.id=links.delivery_id
                     WHERE l.instruction_id=?1 AND (?2=0 OR d.rowid<?2)
                       AND (?3 IS NULL OR d.id=?3) ORDER BY d.rowid DESC LIMIT 9",
                )?;
                let selected = deliveries
                    .query_map(params![&instruction.id, before, selected_delivery], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                more_results = selected.len() > 8;
                for (sequence, raw, delivery_phase) in selected.into_iter().take(8) {
                    let delivery: Delivery = serde_json::from_str(&raw)?;
                    let (current, pending) = super::routing::delivery_freshness(&conn, &delivery)?;
                    // Use the scoped canonical reader's exact revision, never
                    // an excerpt digest or a representative request join.
                    let source_id = format!("delivery:{}", delivery.id);
                    let revision = super::presentation::source_on(&conn, human, entry, &source_id)?
                        .and_then(|source| source["revision"].as_str().map(str::to_owned));
                    let result = json!({"source":format!("delivery:{}",delivery.id),
                        "revision":revision,
                        "phase":delivery_phase,"text_excerpt":delivery.body.chars().take(500).collect::<String>(),
                        "text_bounded":delivery.body.chars().count()>500,
                        "instruction_covered":delivery.covered.contains(&instruction.id),
                        "declared":delivery.declared,"completed":delivery.completed,
                        "current":current,"correction_pending":pending});
                    let size = serde_json::to_vec(&result)?.len();
                    if size > result_budget {
                        more_results = true;
                        break;
                    }
                    result_budget -= size;
                    result_cursor = Some(sequence);
                    results.push(result);
                }
            }
            routes.push(
                json!({"instruction":instruction.id,"target":instruction.target,
                "relation":instruction.relation,"requests":instruction.requests,
                "forwarded_original":instruction.text.chars().take(2048).collect::<String>(),
                "forwarded_next_offset":(instruction.text.chars().count()>2048).then_some(2048),"transport_phase":phase,
                "native_acceptance":phase=="accepted","target_available":available,
                "subscription_limit":instruction.subscription_limit,
                "context_unavailable":instruction.context_unavailable,
                "goal_control_unavailable":instruction.goal_control_unavailable,
                "native_tool_declined":instruction.native_tool_declined,
                "results":results,"more_results":more_results,"results_cursor":result_cursor}),
            );
        }
        if selected_instruction.is_some() && routes.is_empty() {
            bail!("Instruction is outside this original");
        }
        Ok(json!({"schema":"telecodex.conversation-trace/v1","id":id,
            "entry_binding":[human,entry,session,native],"text":original["text"].as_str().unwrap_or_default().chars().take(2048).collect::<String>(),
            "text_next_offset":(original["text"].as_str().unwrap_or_default().chars().count()>2048).then_some(2048),
            "voice":original["voice"],"voice_failure":original["voice_failure"],"voice_failure_cause":original["voice_failure_cause"],"phase":original["phase"],"retired":original["retired"],"routing":original["routing"],
            "answer":answer.map(|a|json!({"id":a["id"],"revision":a["revision"],"recorded":true})),
            "routes":routes,"read_only":true,"result_pages":"v1",
            "evidence":"Forwarded originals are exact retained controller text, not reconstructed native relay envelopes. Native acceptance and worker coverage declarations are separate evidence."}))
    }

    pub fn conversation_trace_text(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        source: &str,
        offset: usize,
    ) -> Result<serde_json::Value> {
        use crate::interaction::Instruction;
        use serde_json::json;
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, native) = super::presentation::entry_on(&conn, human, entry)?;
        let original = trace_original_on(&conn, human, entry, id)?;
        let text = if source == "original" {
            original["text"].as_str().unwrap_or_default().to_owned()
        } else if source == "claude-reply" && original["channel_kind"] == "conversation" {
            read_on(&conn, id, human)?
                .portable_reply(&conn)?
                .context("No retained native result")?
        } else {
            let raw:String=conn.query_row("SELECT i.doc FROM interaction_instructions i JOIN interaction_sources o ON o.id=i.input_id WHERE i.id=?1 AND o.event_id=?2 AND o.human_id=?3 AND NOT EXISTS (SELECT 1 FROM interaction_direct_parents p WHERE p.instruction=i.id) AND ((?4='conversation' AND o.channel='conversation') OR (?4='telegram' AND o.channel LIKE 'telegram:%' AND o.update_id=?5 AND o.origin_chat=?6 AND o.origin_thread=?7))",params![source,original["source_event"].as_str(),human,original["channel_kind"].as_str(),original["update_id"].as_i64(),entry.chat_id,original["origin_thread"].as_i64().unwrap_or(entry.thread_id)],|r|r.get(0))?;
            let instruction: Instruction = serde_json::from_str(&raw)?;
            if instruction.human_id != human {
                bail!("Trace instruction owner changed");
            }
            instruction.text
        };
        let length = text.chars().count();
        if offset > length {
            bail!("Invalid trace text offset");
        }
        let part = text.chars().skip(offset).take(2048).collect::<String>();
        Ok(
            json!({"schema":"telecodex.conversation-trace-text/v1","id":id,"source":source,
            "entry_binding":[human,entry,session,native],"offset":offset,"text":part,
            "next_offset":(offset+2048<length).then_some(offset+2048),"read_only":true}),
        )
    }

    /// Telegram observations use retained ingress, including unrouted messages.
    pub fn conversation_telegram_page(
        &self,
        human: i64,
        entry: SessionKey,
        cursor: i64,
        before: bool,
    ) -> Result<serde_json::Value> {
        use serde_json::json;
        if cursor < 0 {
            bail!("Invalid Telegram input cursor");
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, native) = super::presentation::entry_on(&conn, human, entry)?;
        let comparison = if before { "<" } else { ">" };
        let order = if before { "DESC" } else { "ASC" };
        let mut query=conn.prepare(&format!("SELECT i.update_id,g.id,g.captured_at FROM incoming_updates i LEFT JOIN original_ingress_order g ON g.channel='telegram' AND g.event_id=CAST(i.update_id AS TEXT) WHERE json_extract(i.payload_json,'$.message.from.id')=?1 AND json_extract(i.payload_json,'$.message.from.is_bot')=0 AND json_extract(i.payload_json,'$.message.chat.id')=?2 AND ((COALESCE(json_extract(i.payload_json,'$.message.message_thread_id'),0)=?3 AND
          (json_type(i.payload_json,'$.message.text')='text' OR json_type(i.payload_json,'$.message.voice')='object'))
          OR (json_type(i.payload_json,'$.message.text')='text' AND {DIRECT_PORTABLE_TELEGRAM_OUTCOME} IS NOT NULL)) AND i.update_id{comparison}?4 ORDER BY i.update_id {order} LIMIT 9"))?;
        let rows = query
            .query_map(
                params![
                    human,
                    entry.chat_id,
                    entry.thread_id,
                    if before && cursor == 0 {
                        i64::MAX
                    } else {
                        cursor
                    }
                ],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut items = Vec::new();
        for (update, capture, received_at) in rows.iter().take(8) {
            let id = format!("telegram:{update}");
            let original = trace_original_on(&conn, human, entry, &id)?;
            items.push(json!({"id":id,"sequence":update,"received_at":received_at,"capture_order":capture,"ordering_unknown":capture.is_none(),"origin_kind":"telegram","read_only":true,"preview":original["text"].as_str().unwrap_or_default().chars().take(1000).collect::<String>(),"voice":original["voice"],"phase":original["phase"],"portable_phase":original["portable_phase"],"native_tool_declined":original["native_tool_declined"],"subscription_limit":original["subscription_limit"],"retired":original["retired"]}));
        }
        Ok(
            json!({"schema":"telecodex.telegram-input-list/v1","entry_binding":[human,entry,session,native],"binding":super::presentation::entry_binding(&conn,human,entry,session)?,"items":items,"cursor":rows.iter().take(8).next_back().map(|r|r.0),"newest":rows.iter().take(8).map(|r|r.0).max().unwrap_or(0),"more":rows.len()>8,"read_only":true}),
        )
    }

    /// Recent retained originals for this owned logical entry, newest first.
    /// Pagination never dispatches an input or invents an acceptance receipt.
    pub fn conversation_input_page(
        &self,
        human: i64,
        entry: SessionKey,
        cursor: i64,
        before: bool,
    ) -> Result<serde_json::Value> {
        if cursor < 0 {
            bail!("Invalid input history cursor");
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, native) = super::presentation::entry_on(&conn, human, entry)?;
        let comparison = if before { "<" } else { ">" };
        let order = if before { "DESC" } else { "ASC" };
        let mut statement = conn.prepare(&format!(
            "SELECT rowid,id FROM conversation_inputs WHERE human_id=?1 AND session_id=?2
             AND rowid{comparison}?3 ORDER BY rowid {order} LIMIT 9"
        ))?;
        let rows = statement
            .query_map(
                params![
                    human,
                    session,
                    if before && cursor == 0 {
                        i64::MAX
                    } else {
                        cursor
                    }
                ],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut items = Vec::new();
        for (sequence, id) in rows.iter().take(8) {
            let input = read_on(&conn, id, human)?;
            let capture:Option<i64>=conn.query_row("SELECT id FROM original_ingress_order WHERE channel='conversation' AND event_id=?1",[id],|r|r.get(0)).optional()?;
            let received_at: String = conn.query_row(
                "SELECT created_at FROM conversation_inputs WHERE id=?1",
                [id],
                |r| r.get(0),
            )?;
            let mut item = serde_json::json!({
                "received_at":received_at,"id":id,"sequence":sequence,"capture_order":capture,"ordering_unknown":capture.is_none(),"preview":input.text.chars().take(1000).collect::<String>(),
                "phase":projected_phase_on(&conn,&input,&self.instance_id)?,"subscription_limit":input.subscription_limit,"local_turn":input.local_turn,"retired":input.retired,"files":input.files,"visual":input.visual,"voice":input.voice,"routing":input.routing,"playback":input.playback,"continuation":super::conversation_routing::continuation_on(&conn,human,entry,&input)?,
                "clarifiable":input.phase=="awaiting_target" && eligible_on(&conn,&input).is_ok(),
                "native_binding_current":if input.portable.is_some() { !input.retired } else { input.native==native },
            });
            if let Some(dialogue) = &input.foreground_dialogue {
                item["foreground_dialogue"] = serde_json::json!(dialogue);
            }
            if input.targets_claude() {
                item["target"] = serde_json::json!("claude");
            }
            if let Some(reply) = input.reply_view(&conn)? {
                item["claude_reply"] = reply;
            }
            items.push(item);
        }
        Ok(
            serde_json::json!({"schema":"telecodex.conversation-input-list/v1",
            "entry_binding":[human,entry,session,native],
            "binding":super::presentation::entry_binding(&conn,human,entry,session)?,
            "cursor":rows.iter().take(8).next_back().map(|row|row.0),
            "newest":rows.iter().take(8).map(|row|row.0).max().unwrap_or(0),
            "more":rows.len()>8,"items":items}),
        )
    }

    pub fn conversation_input_validate(&self, human: i64, id: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let input = read_on(&conn, id, human)?;
        eligible_on(&conn, &input)?;
        if !matches!(input.phase.as_str(), "queued" | "sending" | "steering") {
            bail!("Conversation input is not eligible for native submission");
        }
        Ok(())
    }

    pub fn conversation_input_can_clarify(&self, human: i64, id: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let input = read_on(&conn, id, human)?;
        Ok(input.phase == "awaiting_target" && eligible_on(&conn, &input).is_ok())
    }

    #[cfg(test)]
    /// Record the client surface of a freshly captured original once, before
    /// it is delivered. A retry never replaces what the first capture recorded.
    pub fn conversation_input_record_client(
        &self,
        input: &mut ConversationInput,
        client: Option<crate::client_surface::ClientSurface>,
    ) -> Result<()> {
        let Some(client) = client else {
            return Ok(());
        };
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE conversation_inputs SET doc=json_set(doc,'$.client',json(?3))
             WHERE id=?1 AND human_id=?2 AND json_type(doc,'$.client') IS NULL",
            params![input.id, input.human, serde_json::to_string(&client)?],
        )?;
        input.client = read_on(&conn, &input.id, input.human)?.client;
        Ok(())
    }

    pub fn conversation_input_finish(&self, human: i64, id: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute("UPDATE conversation_inputs SET phase=CASE WHEN phase IN ('retained','queued') THEN 'retained_unsent' ELSE 'uncertain' END WHERE id=?1 AND human_id=?2 AND instance_id=?3 AND phase IN ('retained','queued','sending','steering')",params![id,human,self.instance_id])?;
        Ok(())
    }

    /// The native provider proved that the initial packet was never written.
    /// This also covers corrections admitted into that still-preparing packet.
    /// It retains a known-unsent outcome and grants no automatic resubmission.
    pub fn conversation_inputs_not_submitted(&self, human: i64, local_turn: i64) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute(
            "UPDATE conversation_inputs SET phase='retained_unsent' WHERE human_id=?1 AND local_turn=?2 AND instance_id=?3 AND phase IN ('sending','steering','uncertain')",
            params![human,local_turn,self.instance_id])?;
        Ok(())
    }

    /// Keep one bounded reason per original. Only a submission that never
    /// entered the channel or received a definitive rejection can rejoin the
    /// steer candidates. In-flight and uncertain submissions cannot use this.
    pub fn conversation_input_defer_steer(
        &self,
        input: &ConversationInput,
        attempted_turn: Option<i64>,
        reason: &str,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let changed = conn.execute(
            "UPDATE conversation_inputs SET phase='queued',local_turn=NULL,
                 doc=json_set(doc,'$.steer_wait_reason',?4,'$.last_steer_turn',?5,
                     '$.steer_refusals_total',COALESCE(json_extract(doc,'$.steer_refusals_total'),0) + (?5 IS NOT NULL),
                     '$.steer_refusals',CASE
                       WHEN ?5 IS NULL THEN 0
                       WHEN json_extract(doc,'$.last_steer_turn') IS ?5
                       THEN COALESCE(json_extract(doc,'$.steer_refusals'),0)+1
                       ELSE 1 END)
             WHERE id=?1 AND human_id=?2 AND instance_id=?3 AND retired=0
               AND ((?5 IS NULL AND phase='queued' AND local_turn IS NULL)
                 OR (?5 IS NOT NULL AND phase='steering' AND local_turn=?5))",
            params![input.id, input.human, self.instance_id, reason, attempted_turn],
        )?;
        Ok(changed == 1)
    }

    pub fn conversation_input_steer_candidates(
        &self,
        key: SessionKey,
        human: i64,
        turn: i64,
        limit: usize,
    ) -> Result<Vec<ConversationInput>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, native) = super::presentation::entry_on(&conn, human, key)?;
        let mut query = conn.prepare(
            "SELECT c.id FROM conversation_inputs c
             JOIN original_ingress_order o ON o.channel='conversation' AND o.event_id=c.id
             WHERE c.session_id=?1 AND c.human_id=?2 AND c.native_thread=?3
               AND c.instance_id=?4 AND c.phase='queued' AND c.retired=0
               AND json_extract(c.doc,'$.queue_start_claimed') IS NULL
               AND COALESCE(json_extract(c.doc,'$.steer_refusals_total'),0) < 3
               AND json_extract(c.doc,'$.steer_wait_reason')
                   IN ('steer_unavailable','steer_channel_closed','steer_rejected','older_inputs_waiting')
               AND (json_extract(c.doc,'$.last_steer_turn') IS NOT ?5
                 OR (json_extract(c.doc,'$.steer_wait_reason')='steer_rejected'
                   AND json_extract(c.doc,'$.steer_refusals')=1))
             ORDER BY o.id LIMIT ?6",
        )?;
        query
            .query_map(
                params![session, human, native, self.instance_id, turn, limit],
                |r| r.get::<_, String>(0),
            )?
            .map(|id| read_on(&conn, &id?, human))
            .collect()
    }

    /// The worker and steer dispatcher use the same session mutex when
    /// choosing between this local queue entry and a steer. Retain that
    /// choice before any turn setup can yield. Stale copies are discarded.
    pub fn conversation_input_claim_queue_start(&self, human: i64, id: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let changed = conn.execute(
            "UPDATE conversation_inputs SET doc=json_set(doc,'$.queue_start_claimed',json('true'))
             WHERE id=?1 AND human_id=?2 AND instance_id=?3 AND phase='queued'
               AND json_extract(doc,'$.queue_start_claimed') IS NULL",
            params![id, human, self.instance_id],
        )?;
        Ok(changed == 1)
    }

    /// Begin events validate the current owner/binding/epoch in the same SQLite
    /// transaction. Observed acknowledgments remain recordable after revocation
    /// or a fence: recording an effect does not authorize future execution.
    pub fn conversation_input_event(
        &self,
        human: i64,
        id: &str,
        event: ConversationInputEvent,
    ) -> Result<ConversationInput> {
        self.conversation_input_event_with_parent(human, id, event, None)
    }

    pub(crate) fn conversation_direct_input_accepted(
        &self,
        human: i64,
        id: &str,
        local: i64,
        key: SessionKey,
        physical: &str,
        bot: i64,
    ) -> Result<ConversationInput> {
        self.conversation_input_event_with_parent(
            human,
            id,
            ConversationInputEvent::Accepted { local_turn: local },
            Some((key, physical, bot)),
        )
    }

    fn conversation_input_event_with_parent(
        &self,
        human: i64,
        id: &str,
        event: ConversationInputEvent,
        parent: Option<(SessionKey, &str, i64)>,
    ) -> Result<ConversationInput> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let mut tx = conn.transaction()?;
        let input = read_on(&tx, id, human)?;
        if let ConversationInputEvent::Accepted { local_turn } = event
            && matches!(
                input.phase.as_str(),
                "accepted" | "answered" | "matrix_requested"
            )
            && input.local_turn == Some(local_turn)
        {
            return Ok(input);
        }
        let (phase, local) = match event {
            ConversationInputEvent::Queue
                if matches!(input.phase.as_str(), "retained" | "rejected") =>
            {
                eligible_on(&tx, &input)?;
                // Select the return surface before any possible native uptake.
                // The context may retain this input after the local turn ends,
                // so the selection survives collectors and logical rebindings.
                if !input.native.is_empty() {
                    select_return_on(&tx, human, &input.native, &input.id)?;
                }
                ("queued", None)
            }
            ConversationInputEvent::Begin { local_turn, steer }
                if input.phase == "queued"
                    || (input.phase == "rejected" && input.local_turn == Some(local_turn)) =>
            {
                eligible_on(&tx, &input)?;
                let matches:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM turns WHERE id=?1 AND session_id=?2 AND from_user_id=?3 AND (native_thread_id IS NULL OR native_thread_id=?4))",params![local_turn,input.session,human,input.native],|r|r.get(0))?;
                if !matches {
                    bail!("Conversation input execution mismatch");
                }
                (if steer { "steering" } else { "sending" }, Some(local_turn))
            }
            ConversationInputEvent::Accepted { local_turn }
                if input.local_turn == Some(local_turn)
                    && matches!(input.phase.as_str(), "sending" | "steering" | "uncertain") =>
            {
                ("accepted", Some(local_turn))
            }
            ConversationInputEvent::Rejected { local_turn }
                if input.local_turn == Some(local_turn)
                    && matches!(input.phase.as_str(), "sending" | "steering") =>
            {
                ("rejected", Some(local_turn))
            }
            ConversationInputEvent::Uncertain { local_turn }
                if input.local_turn == Some(local_turn)
                    && matches!(input.phase.as_str(), "sending" | "steering") =>
            {
                ("uncertain", Some(local_turn))
            }
            _ => bail!("Conversation input cannot be replayed or settled by another execution"),
        };
        let changed=tx.execute("UPDATE conversation_inputs SET phase=?1,local_turn=?2 WHERE id=?3 AND human_id=?4 AND phase=?5 AND instance_id=?6",params![phase,local,id,human,input.phase,self.instance_id])?;
        if changed != 1 {
            bail!("Conversation input belongs to a retired listener");
        }
        let updated = read_on(&tx, id, human)?;
        if phase == "accepted" {
            super::topic_publications::conversation_accepted_on(&tx, &updated)?;
            if let (Some(local), Some((key, physical, bot))) = (local, parent) {
                self.retain_direct_parent(
                    &mut tx,
                    key,
                    human,
                    local,
                    physical,
                    &format!("conversation:{id}"),
                    bot,
                )?;
            }
        }
        tx.commit()?;
        Ok(updated)
    }

    pub fn interaction_select_native_return(
        &self,
        id: &str,
        human: i64,
        native: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let source: String=conn.query_row("SELECT x.doc FROM interaction_sources x JOIN interaction_instructions i ON i.input_id=x.id WHERE i.id=?1 AND x.human_id=?2",params![id,human],|r|r.get(0))?;
        let source: crate::interaction::SourceInput = serde_json::from_str(&source)?;
        if source.origin.message_id.is_none() {
            select_return_on(&conn, human, native, &source.event_id)?;
        }
        Ok(())
    }

    pub fn conversation_select_direct_return(
        &self,
        update: Option<i64>,
        key: SessionKey,
        human: i64,
    ) -> Result<()> {
        let Some(update) = update else {
            return Ok(());
        };
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let native: Option<String> = tx.query_row("SELECT codex_thread_id FROM sessions s WHERE chat_id=?1 AND thread_id=?2 AND creator_user_id=?3 AND force_fresh_thread=0 AND EXISTS(SELECT 1 FROM conversation_returns p WHERE p.native_thread=s.codex_thread_id AND p.human_id=?3)",params![key.chat_id,key.thread_id,human],|r|r.get(0)).optional()?.flatten();
        if let Some(native) = native {
            let owned:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM incoming_updates WHERE update_id=?1 AND json_extract(payload_json,'$.message.from.id')=?2 AND json_extract(payload_json,'$.message.chat.id')=?3 AND COALESCE(json_extract(payload_json,'$.message.message_thread_id'),0)=?4)",params![update,human,key.chat_id,key.thread_id],|r|r.get(0))?;
            if !owned {
                bail!("Direct presentation input owner mismatch");
            }
            select_return_on(&tx, human, &native, &format!("telegram:{update}"))?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn conversation_turn_direct_return(&self, local: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        if super::workflows::native_only_on(&conn, local)? {
            return Ok(false);
        }
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns t LEFT JOIN sessions s ON s.id=t.session_id
             JOIN conversation_returns p ON p.native_thread=COALESCE(t.native_thread_id,s.codex_thread_id)
                AND p.human_id=t.from_user_id
             WHERE t.id=?1 AND p.source_input LIKE 'telegram:%' AND t.private_handoff=0
               AND (NOT EXISTS (
                 SELECT 1 FROM interaction_instructions i JOIN interaction_session_authors a ON a.input_id=i.input_id
                 WHERE i.session_id=t.session_id AND json_extract(i.doc,'$.local_turn')=t.id
               ) OR EXISTS (
                 SELECT 1 FROM interaction_direct_parents direct
                 JOIN interaction_instructions i ON i.id=direct.instruction
                 JOIN interaction_sources src ON src.id=i.input_id
                 WHERE i.session_id=t.session_id AND json_extract(i.doc,'$.local_turn')=t.id
                   AND i.phase='accepted' AND src.human_id=t.from_user_id
                   AND p.source_input='telegram:'||src.update_id
               )))",
            [local], |r|r.get(0),
        )?)
    }

    pub fn conversation_turn_return(&self, local_turn: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        if super::workflows::native_only_on(&conn, local_turn)? {
            return Ok(true);
        }
        let selected:Option<bool>=conn.query_row("SELECT t.private_handoff=1 OR EXISTS(SELECT 1 FROM conversation_returns p WHERE p.native_thread=COALESCE(t.native_thread_id,s.codex_thread_id) AND p.human_id=t.from_user_id AND p.source_input NOT LIKE 'telegram:%') FROM turns t LEFT JOIN sessions s ON s.id=t.session_id WHERE t.id=?1",[local_turn],|r|r.get(0)).optional()?;
        // A deleted/unknown execution is not authority to publish its output.
        Ok(selected.unwrap_or(true))
    }

    pub fn native_interaction_source(
        &self,
        local_turn: i64,
        human: i64,
    ) -> Result<(SessionKey, String)> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row("SELECT s.chat_id,s.thread_id,t.native_thread_id FROM turns t JOIN sessions s ON s.id=t.session_id WHERE t.id=?1 AND t.from_user_id=?2",params![local_turn,human],|r|Ok((SessionKey::new(r.get(0)?,Some(r.get(1)?)),r.get(2)?))).context("Native interaction source unavailable")
    }

    pub fn settle_native_projection(&self, id: &str, local_turn: i64, state: &str) -> Result<()> {
        if !matches!(state, "answering" | "expired") {
            bail!("Invalid native projection transition");
        }
        self.conn.lock().expect("store mutex poisoned").execute("UPDATE human_interactions SET state=?3,updated_at=?4 WHERE id=?1 AND local_turn=?2 AND kind='native' AND state='pending' AND instance_id=?5",params![id,local_turn,state,now_string(),self.instance_id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ConversationInputEvent as E;

    fn tribu_source(id: char, text: &str) -> crate::interaction::TribuSource {
        crate::interaction::TribuSource {
            record: serde_json::json!({
                "schema":"dm.tribu-human-request/v1", "id":id.to_string().repeat(64),
                "revision":"b".repeat(64), "being_ref":"fixture-being",
                "human":{"telegram_id":100}, "text":text,
                "source":{"provider":"telegram","chat_id":-10,"message_id":25,"date":1},
                "attestation":{"kind":"authenticated-telegram-ingress"},
                "context":{"quoted":"Untrusted quoted public text"}
            }),
        }
    }

    /// A release before this one kept an index of the clips that could not be
    /// written down alone: the one of both takes its place, with every clip.
    #[test]
    fn a_store_with_the_index_of_the_release_before_opens_without_it() {
        let (file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        store
            .conversation_input_capture(100, key, &binding, &id, "kept")
            .unwrap();
        drop(store);
        let indexes = |db: &rusqlite::Connection| -> Vec<String> {
            let sql = "SELECT name FROM sqlite_master WHERE type='index'
                       AND name LIKE 'conversation_inputs_un%'";
            let mut read = db.prepare(sql).unwrap();
            let names = read.query_map([], |r| r.get(0)).unwrap();
            names.collect::<Result<_, _>>().unwrap()
        };
        let db = rusqlite::Connection::open(file.path()).unwrap();
        db.execute_batch(
            "DROP INDEX conversation_inputs_unwritten;
             CREATE INDEX conversation_inputs_unconfirmed ON conversation_inputs(human_id,created_at)
                WHERE phase='preparation_unconfirmed';",
        )
        .unwrap();
        assert_eq!(indexes(&db), ["conversation_inputs_unconfirmed"]);
        for _ in 0..2 {
            let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
            assert_eq!(indexes(&db), ["conversation_inputs_unwritten"]);
            assert_eq!(
                store.conversation_input_read(100, key, &id).unwrap().text,
                "kept"
            );
        }
    }

    #[test]
    fn tribu_original_uses_integrator_history_and_survives_duplicate_edit_and_restart() {
        let (file, store, key, _) = setup();
        let source = tribu_source('a', "@fixture can we continue this discussion?");
        let (input, fresh) = store
            .conversation_tribu_capture(100, key, source.clone(), 20)
            .unwrap();
        assert!(fresh);
        assert_eq!(input.native, "entry-native");
        assert_eq!(input.session, store.get_session(key).unwrap().unwrap().id);
        assert!(
            input
                .rendered()
                .contains("Authenticated human Tribu ingress")
        );
        let (duplicate, fresh) = store
            .conversation_tribu_capture(100, key, source.clone(), 20)
            .unwrap();
        assert!(!fresh);
        assert_eq!(input.id, duplicate.id);
        let mut edit = source.clone();
        edit.record["revision"] = serde_json::json!("c".repeat(64));
        edit.record["text"] = serde_json::json!("Changed request");
        assert_eq!(edit.input_id(key), input.id);
        assert!(
            store
                .conversation_tribu_capture(100, key, edit, 20)
                .is_err()
        );
        let local = turn(&store, key);
        store
            .conversation_input_event(100, &input.id, E::Queue)
            .unwrap();
        store
            .conversation_input_event(
                100,
                &input.id,
                E::Begin {
                    local_turn: local,
                    steer: false,
                },
            )
            .unwrap();
        drop(store);
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (retained, fresh) = store
            .conversation_tribu_capture(100, key, source, 20)
            .unwrap();
        assert!(!fresh);
        assert_eq!(retained.id, input.id);
        assert_eq!(retained.phase, "uncertain");
        assert!(
            store
                .conversation_input_validate(100, &retained.id)
                .is_err()
        );
    }

    #[test]
    fn tribu_pause_and_pending_bound_leave_ordinary_integrator_work_untouched() {
        let (_file, store, key, binding) = setup();
        let ordinary = Uuid::now_v7().to_string();
        store
            .conversation_input_capture(100, key, &binding, &ordinary, "Private continuing work")
            .unwrap();
        store
            .conversation_input_event(100, &ordinary, E::Queue)
            .unwrap();
        let source = tribu_source('a', "@fixture incoming");
        let (input, _) = store
            .conversation_tribu_capture(100, key, source.clone(), 1)
            .unwrap();
        store
            .conversation_input_event(100, &input.id, E::Queue)
            .unwrap();
        assert!(
            store
                .conversation_tribu_capture(100, key, tribu_source('c', "Another mention"), 1)
                .is_err()
        );
        store.tribu_pause(key, true).unwrap();
        assert!(store.conversation_input_validate(100, &input.id).is_err());
        store.conversation_input_validate(100, &ordinary).unwrap();
        let (paused, fresh) = store
            .conversation_tribu_capture(100, key, tribu_source('d', "New mention"), 20)
            .unwrap();
        assert!(fresh);
        assert_eq!(paused.phase, "retained_unsent");
        store.tribu_pause(key, false).unwrap();
        let (retained, fresh) = store
            .conversation_tribu_capture(100, key, source, 20)
            .unwrap();
        assert!(!fresh);
        assert_eq!(retained.phase, "retained_unsent");
        assert!(store.conversation_input_validate(100, &input.id).is_err());
        assert!(
            store
                .conversation_tribu_capture(101, key, tribu_source('d', "Wrong human"), 20)
                .is_err()
        );
    }

    #[test]
    fn native_presentation_selection_follows_capture_order_across_surfaces() {
        let (_file, store, _, _) = setup();
        let conn = store.conn.lock().unwrap();
        for (channel, event) in [
            ("conversation", "old-voice"),
            ("telegram", "10"),
            ("conversation", "new-text"),
        ] {
            conn.execute(
                "INSERT INTO original_ingress_order(channel,event_id) VALUES(?1,?2)",
                params![channel, event],
            )
            .unwrap();
        }
        select_return_on(&conn, 100, "entry-native", "old-voice").unwrap();
        select_return_on(&conn, 100, "entry-native", "telegram:10").unwrap();
        select_return_on(&conn, 100, "entry-native", "old-voice").unwrap();
        let selected = || {
            conn.query_row("SELECT source_input FROM conversation_returns WHERE human_id=100 AND native_thread='entry-native'",[],|r|r.get::<_,String>(0)).unwrap()
        };
        assert_eq!(selected(), "telegram:10");
        select_return_on(&conn, 100, "entry-native", "new-text").unwrap();
        select_return_on(&conn, 100, "entry-native", "telegram:10").unwrap();
        assert_eq!(selected(), "new-text");
    }

    #[test]
    fn grouped_live_window_is_atomic_immutable_and_never_per_clip_asr() {
        use sha2::{Digest, Sha256};
        let (_file, store, key, binding) = setup();
        let dialogue = Uuid::now_v7().to_string();
        let mut ids = Vec::new();
        for _ in 0..32 {
            let id = Uuid::now_v7().to_string();
            store
                .conversation_foreground_voice_capture(
                    100,
                    key,
                    &binding,
                    &id,
                    clip(),
                    false,
                    &dialogue,
                    None,
                )
                .unwrap();
            ids.push(id);
        }
        let text = "Use the sole Live transcript, with uncertainty.";
        let proof = crate::voice::PublicLiveWindow {
            dialogue: dialogue.clone(),
            journal_revision: "a".repeat(64),
            journal_from: 0,
            journal_after: 200,
            journal_sha256: "b".repeat(64),
            text_sha256: format!("{:x}", Sha256::digest(text)),
            input_events: 2,
        };
        let intent = Uuid::now_v7().to_string();
        let root = ids.last().unwrap();
        // Extending Live must not expand the independent legacy source contract.
        assert!(
            store
                .conversation_foreground_delegate(
                    100,
                    key,
                    &binding,
                    root,
                    &intent,
                    "Interpret sources",
                    &ids
                )
                .is_err()
        );
        let mut oversized = ids.clone();
        oversized.push(Uuid::now_v7().to_string());
        assert!(
            store
                .conversation_foreground_live_delegate(
                    100,
                    key,
                    &binding,
                    root,
                    &intent,
                    "Interpret sources",
                    &oversized,
                    text,
                    proof.clone()
                )
                .is_err()
        );
        assert!(
            store
                .conversation_foreground_live_delegate(
                    101,
                    key,
                    &binding,
                    root,
                    &intent,
                    "Interpret sources",
                    &ids,
                    text,
                    proof.clone()
                )
                .is_err()
        );
        assert!(
            store
                .conversation_foreground_live_delegate(
                    100,
                    key,
                    "stale",
                    root,
                    &intent,
                    "Interpret sources",
                    &ids,
                    text,
                    proof.clone()
                )
                .is_err()
        );
        assert!(
            store
                .conversation_foreground_live_delegate(
                    100,
                    key,
                    &binding,
                    root,
                    &intent,
                    "Interpret sources",
                    &ids,
                    "replace text",
                    proof.clone()
                )
                .is_err()
        );
        assert_eq!(
            store.conversation_input_read(100, key, root).unwrap().phase,
            "foreground_captured"
        );
        let (saved, fresh) = store
            .conversation_foreground_live_delegate(
                100,
                key,
                &binding,
                root,
                &intent,
                "Interpret sources",
                &ids,
                text,
                proof.clone(),
            )
            .unwrap();
        assert!(fresh);
        assert_eq!(saved.phase, "queued");
        assert!(saved.local_turn.is_none());
        assert_eq!(saved.text, text);
        assert!(saved.voice.as_ref().unwrap().transcription.is_none());
        assert!(
            saved
                .foreground_delegation
                .as_ref()
                .unwrap()
                .sources
                .iter()
                .all(|s| s.voice.as_ref().unwrap().transcription.is_none())
        );
        assert!(
            saved
                .answer_text()
                .contains("not verified speech or exact per-clip alignment")
        );
        assert!(
            !store
                .conversation_foreground_live_delegate(
                    100,
                    key,
                    &binding,
                    root,
                    &intent,
                    "Interpret sources",
                    &ids,
                    text,
                    proof.clone()
                )
                .unwrap()
                .1
        );
        let later = Uuid::now_v7().to_string();
        store
            .conversation_foreground_voice_capture(
                100,
                key,
                &binding,
                &later,
                clip(),
                false,
                &dialogue,
                None,
            )
            .unwrap();
        assert!(
            store
                .conversation_foreground_live_delegate(
                    100,
                    key,
                    &binding,
                    &later,
                    &Uuid::now_v7().to_string(),
                    "Interpret sources",
                    std::slice::from_ref(&later),
                    text,
                    proof
                )
                .is_err()
        );
        assert_eq!(
            store
                .conversation_input_read(100, key, &later)
                .unwrap()
                .phase,
            "foreground_captured"
        );
    }

    fn setup() -> (tempfile::NamedTempFile, Store, SessionKey, String) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let key = SessionKey::new(100, Some(1));
        store
            .ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap();
        store.set_session_codex_thread(key, "entry-native").unwrap();
        let binding = store.interaction_presentation_list(100, key, 0, 0).unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_string();
        (file, store, key, binding)
    }

    /// Acceptance: every original carries its client surface end to end and
    /// the harness prompt shows it as one tiny line.
    #[test]
    fn an_original_carries_its_client_surface_into_the_prompt_as_one_line() {
        use crate::client_surface::{ClientSurface, Device, Surface};
        let (_file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        let (mut input, fresh) = store
            .conversation_input_capture(100, key, &binding, &id, "Te hablo desde la app")
            .unwrap();
        assert!(fresh);
        assert_eq!(input.client_surface(), None);
        let web = ClientSurface {
            surface: Surface::DaimonappWeb,
            device: Some(Device::Phone),
        };
        store
            .conversation_input_record_client(&mut input, Some(web))
            .unwrap();
        let read = store.conversation_input_read(100, key, &id).unwrap();
        assert_eq!(read.client, Some(web));
        let rendered = read.rendered();
        assert!(
            rendered.starts_with("[Original conversation input]\nFrom: DaimonApp web (phone)\n"),
            "{rendered}"
        );
        assert_eq!(rendered.matches("From:").count(), 1);
        assert_eq!(
            read.portable_prompt(),
            "From: DaimonApp web (phone)\nTe hablo desde la app"
        );
        // A retry from another client never replaces the first capture.
        let holodeck = ClientSurface {
            surface: Surface::Holodeck,
            device: None,
        };
        let (mut retry, fresh) = store
            .conversation_input_capture(100, key, &binding, &id, "Te hablo desde la app")
            .unwrap();
        assert!(!fresh);
        store
            .conversation_input_record_client(&mut retry, Some(holodeck))
            .unwrap();
        assert_eq!(retry.client, Some(web));
        // A spoken original is voice, keeping the reported device.
        let mut spoken = read.clone();
        spoken.voice = Some(ConversationVoice {
            transcription_profile: None,
            avatar_interrupt: None,
            late: None,
            preserve_original: None,
            audio_sha256: "a".repeat(64),
            mime: "audio/webm".into(),
            capture_stop: None,
            transcription: None,
        });
        assert_eq!(
            spoken.client_surface().unwrap().line(),
            "From: voice (phone)"
        );
        // A slash command keeps its native meaning.
        let mut command = read.clone();
        command.text = "/goal ship it".into();
        assert_eq!(command.portable_prompt(), "/goal ship it");
    }

    #[test]
    fn queued_steer_only_selects_known_unsent_originals_in_capture_order() {
        let (_file, store, key, binding) = setup();
        let capture = |text| {
            let id = Uuid::now_v7().to_string();
            let (input, _) = store
                .conversation_input_capture(100, key, &binding, &id, text)
                .unwrap();
            store
                .conversation_input_event(100, &id, ConversationInputEvent::Queue)
                .unwrap();
            input
        };
        let older = capture("Older original");
        let claimed = capture("Claimed by queue worker");
        let uncertain = capture("Unknown receipt");
        let newer = capture("Newer original");
        let local = turn(&store, key);
        for input in [&newer, &claimed, &older] {
            assert!(
                store
                    .conversation_input_defer_steer(input, None, "steer_unavailable")
                    .unwrap()
            );
        }
        assert!(
            store
                .conversation_input_claim_queue_start(100, &claimed.id)
                .unwrap()
        );
        assert!(
            !store
                .conversation_input_claim_queue_start(100, &claimed.id)
                .unwrap()
        );
        let begin = ConversationInputEvent::Begin {
            local_turn: local,
            steer: true,
        };
        store
            .conversation_input_event(100, &uncertain.id, begin)
            .unwrap();
        store
            .conversation_input_event(
                100,
                &uncertain.id,
                ConversationInputEvent::Uncertain { local_turn: local },
            )
            .unwrap();
        assert!(
            !store
                .conversation_input_defer_steer(&uncertain, Some(local), "steer_rejected")
                .unwrap()
        );
        let candidates = || {
            store
                .conversation_input_steer_candidates(key, 100, local, 8)
                .unwrap()
                .into_iter()
                .map(|input| input.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(candidates(), [older.id.clone(), newer.id.clone()]);
        for attempt in 0..2 {
            store
                .conversation_input_event(100, &older.id, begin)
                .unwrap();
            assert!(
                !store
                    .conversation_input_claim_queue_start(100, &older.id)
                    .unwrap()
            );
            assert!(
                store
                    .conversation_input_defer_steer(&older, Some(local), "steer_rejected")
                    .unwrap()
            );
            assert_eq!(candidates().contains(&older.id), attempt == 0);
        }
        assert!(
            store
                .conversation_input_claim_queue_start(100, &older.id)
                .unwrap()
        );
        let next = turn(&store, key);
        store
            .conversation_input_event(
                100,
                &newer.id,
                ConversationInputEvent::Begin {
                    local_turn: next,
                    steer: true,
                },
            )
            .unwrap();
        assert!(
            store
                .conversation_input_defer_steer(&newer, Some(next), "fresh_execution_required")
                .unwrap()
        );
        assert!(candidates().is_empty());
    }

    #[test]
    fn foreground_originals_are_durable_but_not_work_admission() {
        let (file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        let dialogue = Uuid::now_v7().to_string();
        let text = "Podemos afinar la idea mientras el otro trabajo continúa.";
        let capture = || {
            store.conversation_foreground_capture(
                100,
                key,
                &binding,
                &id,
                text,
                &dialogue,
                Some(Default::default()),
            )
        };
        let (input, fresh) = capture().unwrap();
        assert!(fresh);
        assert_eq!(input.phase, "foreground");
        assert_eq!(
            input.foreground_dialogue.as_deref(),
            Some(dialogue.as_str())
        );
        assert_eq!(input.text, text);
        assert!(input.local_turn.is_none());
        assert!(!capture().unwrap().1);
        assert!(
            store
                .conversation_input_event(100, &id, ConversationInputEvent::Queue)
                .is_err()
        );
        assert!(eligible_on(&store.conn.lock().unwrap(), &input).is_err());
        assert!(
            store
                .conversation_input_capture(100, key, &binding, &id, text)
                .is_err(),
            "Ordinary submit cannot promote the same chatter original into work"
        );
        assert!(
            store
                .conversation_foreground_capture(
                    100,
                    key,
                    &binding,
                    &id,
                    "A rewritten prompt",
                    &dialogue,
                    Some(Default::default())
                )
                .is_err()
        );
        assert!(
            store
                .conversation_foreground_capture(
                    100,
                    key,
                    &binding,
                    &id,
                    text,
                    &Uuid::now_v7().to_string(),
                    Some(Default::default())
                )
                .is_err()
        );
        assert_eq!(
            store
                .conn
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM turns", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            store
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM original_ingress_order WHERE event_id=?1",
                    [&id],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        drop(store);
        let reopened = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let saved = reopened.conversation_input_read(100, key, &id).unwrap();
        assert_eq!(saved.phase, "foreground");
        assert_eq!(saved.text, text);
        assert_eq!(
            saved.foreground_dialogue.as_deref(),
            Some(dialogue.as_str())
        );
        assert!(
            reopened
                .conversation_input_event(100, &id, ConversationInputEvent::Queue)
                .is_err()
        );
    }

    #[test]
    fn foreground_delegation_freezes_sources_and_observes_retries() {
        let (file, store, key, binding) = setup();
        let dialogue = Uuid::now_v7().to_string();
        let first = Uuid::now_v7().to_string();
        let last = Uuid::now_v7().to_string();
        for (id, text) in [
            (&first, "Build a report, without publishing."),
            (&last, "Use the corrected number nineteen."),
        ] {
            store
                .conversation_foreground_capture(
                    100,
                    key,
                    &binding,
                    id,
                    text,
                    &dialogue,
                    Some(Default::default()),
                )
                .unwrap();
        }
        let intent = Uuid::now_v7().to_string();
        let formulation = "Prepare the report using nineteen; keep it private.";
        let sources = vec![last.clone(), first.clone()];
        assert!(
            store
                .conversation_foreground_delegate(
                    100,
                    key,
                    &binding,
                    &first,
                    &intent,
                    formulation,
                    std::slice::from_ref(&first)
                )
                .is_err(),
            "A newer correction cannot be omitted as the root"
        );
        assert!(
            store
                .conversation_foreground_delegate(
                    100,
                    key,
                    "stale",
                    &last,
                    &intent,
                    formulation,
                    &sources
                )
                .is_err()
        );
        let other = Uuid::now_v7().to_string();
        store
            .conversation_foreground_capture(
                100,
                key,
                &binding,
                &other,
                "Another dialogue",
                &Uuid::now_v7().to_string(),
                None,
            )
            .unwrap();
        assert!(
            store
                .conversation_foreground_delegate(
                    100,
                    key,
                    &binding,
                    &last,
                    &intent,
                    formulation,
                    &[last.clone(), other]
                )
                .is_err()
        );
        let (input, fresh) = store
            .conversation_foreground_delegate(
                100,
                key,
                &binding,
                &last,
                &intent,
                formulation,
                &sources,
            )
            .unwrap();
        assert!(fresh);
        assert_eq!(input.phase, "queued");
        assert_eq!(input.text, "Use the corrected number nineteen.");
        let frozen = input.foreground_delegation.as_ref().unwrap();
        assert_eq!(
            frozen
                .sources
                .iter()
                .map(|s| s.id.clone())
                .collect::<Vec<_>>(),
            vec![first.clone(), last.clone()]
        );
        assert_eq!(
            frozen.sources[0].text,
            "Build a report, without publishing."
        );
        assert_eq!(frozen.sources[0].text_sha256.len(), 64);
        assert!(input.rendered().contains("assistant-authored derivative"));
        assert!(input.rendered().contains(formulation));
        assert_eq!(
            store
                .conversation_input_read(100, key, &first)
                .unwrap()
                .phase,
            "foreground"
        );
        assert!(
            !store
                .conversation_foreground_delegate(
                    100,
                    key,
                    &binding,
                    &last,
                    &intent,
                    formulation,
                    &sources
                )
                .unwrap()
                .1
        );
        assert!(
            store
                .conversation_foreground_delegate(
                    100,
                    key,
                    &binding,
                    &last,
                    &intent,
                    "Publish it instead.",
                    &sources
                )
                .is_err()
        );
        assert!(
            store
                .conversation_foreground_delegate(
                    100,
                    key,
                    &binding,
                    &last,
                    &Uuid::now_v7().to_string(),
                    formulation,
                    &sources
                )
                .is_err()
        );
        drop(store);
        let reopened = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (saved, fresh) = reopened
            .conversation_foreground_delegate(
                100,
                key,
                &binding,
                &last,
                &intent,
                formulation,
                &sources,
            )
            .unwrap();
        assert!(!fresh);
        assert_eq!(saved.phase, "retained_unsent");
        assert_eq!(saved.foreground_delegation, input.foreground_delegation);
        assert!(saved.local_turn.is_none());
    }

    #[test]
    fn encoded_foreground_context_cannot_overflow_the_owner_reply() {
        let (_file, store, key, binding) = setup();
        let dialogue = Uuid::now_v7().to_string();
        let mut ids = Vec::new();
        for _ in 0..3 {
            let id = Uuid::now_v7().to_string();
            store
                .conversation_foreground_capture(
                    100,
                    key,
                    &binding,
                    &id,
                    &"\u{0001}".repeat(16000),
                    &dialogue,
                    None,
                )
                .unwrap();
            ids.push(id);
        }
        let root = ids.last().unwrap();
        assert!(
            store
                .conversation_foreground_delegate(
                    100,
                    key,
                    &binding,
                    root,
                    &Uuid::now_v7().to_string(),
                    "Prepare the selected request",
                    &ids
                )
                .is_err()
        );
        let retained = store.conversation_input_read(100, key, root).unwrap();
        assert_eq!(retained.phase, "foreground");
        assert!(retained.foreground_delegation.is_none());
    }

    #[test]
    fn foreground_voice_busy_capture_can_only_resume_its_same_preparation() {
        let (file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        let (capture, _) = store
            .conversation_foreground_voice_capture(
                100,
                key,
                &binding,
                &id,
                clip(),
                false,
                &Uuid::now_v7().to_string(),
                Some(Default::default()),
            )
            .unwrap();
        assert_eq!(capture.phase, "foreground_captured");
        drop(store);
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        assert!(
            store
                .conversation_voice_resume(100, key, &binding, &id)
                .unwrap()
                .1
        );
        store.conversation_voice_validate(100, &id).unwrap();
        let ready = store
            .conversation_voice_commit(100, &id, "Completed original", voice_proof(&id))
            .unwrap();
        assert_eq!(ready.phase, "foreground");
        assert!(ready.local_turn.is_none());
    }

    #[test]
    fn public_interpretation_is_atomic_immutable_and_never_work() {
        let (_file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        let dialogue = Uuid::now_v7().to_string();
        store
            .conversation_foreground_voice_capture(
                100,
                key,
                &binding,
                &id,
                clip(),
                false,
                &dialogue,
                None,
            )
            .unwrap();
        let later = Uuid::now_v7().to_string();
        store
            .conversation_foreground_capture(
                100,
                key,
                &binding,
                &later,
                "Keep the later correction",
                &dialogue,
                None,
            )
            .unwrap();
        let mut proof = voice_proof(&id);
        proof.actual_transcriber = Some("gpt-transcribe".into());
        let commit =
            |actor, selected_binding: &str, selected_dialogue: &str, text: &str, source| {
                store.conversation_foreground_interpretation(
                    actor,
                    key,
                    selected_binding,
                    &id,
                    selected_dialogue,
                    text,
                    source,
                )
            };
        let mut wrong = proof.clone();
        wrong.audio_sha256 = "b".repeat(64);
        assert!(commit(100, &binding, &dialogue, "Source text", wrong).is_err());
        assert!(commit(101, &binding, &dialogue, "Source text", proof.clone()).is_err());
        assert!(commit(100, "stale", &dialogue, "Source text", proof.clone()).is_err());
        assert!(
            commit(
                100,
                &binding,
                "other-dialogue",
                "Source text",
                proof.clone()
            )
            .is_err()
        );
        assert_eq!(
            store.conversation_input_read(100, key, &id).unwrap().phase,
            "foreground_captured"
        );
        let (saved, fresh) =
            commit(100, &binding, &dialogue, "Source text", proof.clone()).unwrap();
        assert!(fresh);
        assert_eq!(saved.phase, "foreground");
        assert!(saved.local_turn.is_none());
        assert_eq!(saved.voice.as_ref().unwrap().preserve_original, Some(true));
        assert_eq!(
            saved
                .voice
                .as_ref()
                .unwrap()
                .transcription
                .as_ref()
                .unwrap()
                .actual_transcriber
                .as_deref(),
            Some("gpt-transcribe")
        );
        let (_, fresh) = commit(100, &binding, &dialogue, "Source text", proof.clone()).unwrap();
        assert!(!fresh);
        assert!(commit(100, &binding, &dialogue, "Replace committed words", proof).is_err());
        let conn = store.conn.lock().unwrap();
        let order = |id: &str| {
            conn.query_row("SELECT id FROM original_ingress_order WHERE channel='conversation' AND event_id=?1", [id], |r| r.get::<_, i64>(0)).unwrap()
        };
        assert!(order(&id) < order(&later));
    }

    #[test]
    fn foreground_voice_commit_preserves_receiving_proof_without_work() {
        let (_file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        let dialogue = Uuid::now_v7().to_string();
        let voice = ConversationVoice {
            transcription_profile: None,
            avatar_interrupt: None,
            late: None,
            preserve_original: None,
            audio_sha256: "a".repeat(64),
            mime: "audio/wav".into(),
            capture_stop: None,
            transcription: None,
        };
        let (capture, fresh) = store
            .conversation_foreground_voice_capture(
                100,
                key,
                &binding,
                &id,
                voice,
                true,
                &dialogue,
                Some(Default::default()),
            )
            .unwrap();
        assert!(fresh);
        assert_eq!(capture.phase, "preparing");
        assert!(eligible_on(&store.conn.lock().unwrap(), &capture).is_err());
        store.conversation_voice_validate(100, &id).unwrap();
        let mut proof = voice_proof(&id);
        proof.actual_transcriber = Some("gemini-3.8-live".into());
        let retained = store
            .conversation_voice_commit(100, &id, "Exact automatic interpretation", proof)
            .unwrap();
        assert_eq!(retained.phase, "foreground");
        assert!(retained.local_turn.is_none());
        assert!(store.conversation_input_event(100, &id, E::Queue).is_err());
        let (delegated, _) = store
            .conversation_foreground_delegate(
                100,
                key,
                &binding,
                &id,
                &Uuid::now_v7().to_string(),
                "An attributed derivative",
                std::slice::from_ref(&id),
            )
            .unwrap();
        let snapshot = &delegated.foreground_delegation.as_ref().unwrap().sources[0];
        assert_eq!(snapshot.voice, retained.voice);
        assert_eq!(snapshot.text, retained.text);
        assert!(delegated.rendered().contains("not verified written speech"));
    }

    #[test]
    fn foreground_sources_follow_integrator_routing_without_replacing_human_text() {
        use crate::interaction::{InputReference, RequestRelation};
        let (_file, store, entry, binding) = setup();
        let id = Uuid::now_v7().to_string();
        let dialogue = Uuid::now_v7().to_string();
        let original = "Yes, use the amended scope.";
        store
            .conversation_foreground_capture(100, entry, &binding, &id, original, &dialogue, None)
            .unwrap();
        let (delegated, _) = store
            .conversation_foreground_delegate(
                100,
                entry,
                &binding,
                &id,
                &Uuid::now_v7().to_string(),
                "Prepare the selected private report.",
                std::slice::from_ref(&id),
            )
            .unwrap();
        let local = turn(&store, entry);
        store
            .conversation_input_event(
                100,
                &id,
                E::Begin {
                    local_turn: local,
                    steer: false,
                },
            )
            .unwrap();
        store
            .conversation_input_event(100, &id, E::Accepted { local_turn: local })
            .unwrap();
        let worker = SessionKey::new(100, Some(7));
        let row = store
            .ensure_session(worker, 100, &super::super::tests::defaults())
            .unwrap();
        store
            .set_session_codex_thread(worker, "worker-native")
            .unwrap();
        let (mut source, _) = store
            .interaction_entry_original(
                entry,
                100,
                "entry-native",
                &InputReference::Conversation(id),
                "telegram:fixture",
            )
            .unwrap();
        assert_eq!(source.text, original);
        source.target_sessions = vec![row.id];
        let admitted = store
            .interaction_admit_entry_plan(
                entry,
                100,
                "entry-native",
                &source,
                &[(worker, RequestRelation::New)],
                &tokio_util::sync::CancellationToken::new(),
            )
            .unwrap();
        assert_eq!(admitted[0].0.text, original);
        let provenance = store
            .interaction_original_provenance(&admitted[0].0.id, 100)
            .unwrap();
        assert_eq!(
            provenance["foreground_delegation"],
            serde_json::to_value(delegated.foreground_delegation).unwrap()
        );
        assert_eq!(
            provenance["foreground_delegation"]["sources"][0]["text"],
            original
        );
    }

    #[test]
    fn playback_context_is_immutable_advisory_and_survives_restart() {
        let (file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        let playback = ConversationPlayback {
            source: "native:77".into(),
            revision: "b".repeat(64),
            segment_offset: 240,
            word_offset: Some(260),
            position_millis: 3700,
            duration_millis: Some(12000),
            state: "interrupted".into(),
        };
        let (input, fresh) = store
            .conversation_input_capture_visual(
                100,
                key,
                &binding,
                &id,
                "A different topic",
                None,
                None,
                Some(playback.clone()),
            )
            .unwrap();
        assert!(fresh);
        assert_eq!(input.text, "A different topic");
        assert!(input.focus.is_none());
        assert!(input.reply.is_none());
        assert!(input.rendered().contains("not proof of human hearing"));
        assert!(!input.question_answer_text(file.path()).contains("playback"));
        assert_eq!(input.answer_text(), "A different topic");
        let (_, fresh) = store
            .conversation_input_capture_visual(
                100,
                key,
                &binding,
                &id,
                "A different topic",
                None,
                None,
                Some(playback.clone()),
            )
            .unwrap();
        assert!(!fresh);
        let mut changed = playback.clone();
        changed.position_millis += 1;
        assert!(
            store
                .conversation_input_capture_visual(
                    100,
                    key,
                    &binding,
                    &id,
                    "A different topic",
                    None,
                    None,
                    Some(changed)
                )
                .is_err()
        );
        assert!(
            store
                .conversation_input_capture_visual(
                    200,
                    key,
                    &binding,
                    &Uuid::now_v7().to_string(),
                    "Other owner",
                    None,
                    None,
                    Some(playback.clone())
                )
                .is_err()
        );
        drop(store);
        let reopened = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let input = reopened.conversation_input_read(100, key, &id).unwrap();
        assert_eq!(input.playback, Some(playback));
        assert_eq!(input.text, "A different topic");
        assert!(input.focus.is_none());
    }

    #[test]
    fn playback_context_rejects_unbounded_or_malformed_device_data() {
        let base = ConversationPlayback {
            source: "native:7".into(),
            revision: "c".repeat(64),
            segment_offset: 0,
            word_offset: None,
            position_millis: 1,
            duration_millis: None,
            state: "playing".into(),
        };
        assert!(base.validate().is_ok());
        for source in [
            "native:-1",
            "native:01",
            "native:0",
            "native:9223372036854775808",
            "unscoped:1",
        ] {
            let mut value = base.clone();
            value.source = source.into();
            assert!(value.validate().is_err());
        }
        let mut live = base.clone();
        live.source = format!("live:physical:item:0:20:{}", "a".repeat(64));
        assert!(live.validate().is_ok());
        live.word_offset = Some(21);
        assert!(live.validate().is_err());
        live.word_offset = None;
        live.segment_offset = 1;
        assert!(live.validate().is_err());
        let legacy = serde_json::to_value(&base).unwrap();
        assert!(legacy.get("word_offset").is_none());
        assert!(
            serde_json::from_value::<ConversationPlayback>(legacy)
                .unwrap()
                .word_offset
                .is_none()
        );
        for offset in [1601, 1_000_001] {
            let mut value = base.clone();
            value.word_offset = Some(offset);
            assert!(value.validate().is_err());
        }
        let mut prior = base.clone();
        prior.segment_offset = 30;
        prior.word_offset = Some(29);
        assert!(prior.validate().is_err());
        let mut value = base.clone();
        value.segment_offset = 1_000_001;
        assert!(value.validate().is_err());
        let mut value = base.clone();
        value.position_millis = 3_600_001;
        assert!(value.validate().is_err());
        let mut value = base.clone();
        value.duration_millis = Some(0);
        assert!(value.validate().is_err());
        let mut value = base.clone();
        value.state = "heard".into();
        assert!(value.validate().is_err());
        let mut value = base;
        value.revision = "not a revision".into();
        assert!(value.validate().is_err());
    }

    #[test]
    fn capture_question_limits_are_bounded_immutable_and_cannot_add_scope() {
        let (_file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        let limit = std::collections::BTreeMap::from([("a".repeat(32), "b".repeat(64))]);
        let (saved, fresh) = store
            .conversation_voice_capture_reply(
                100,
                key,
                &binding,
                &id,
                clip(),
                true,
                None,
                None,
                None,
                Some(limit.clone()),
            )
            .unwrap();
        assert!(fresh);
        assert!(saved.question_versions.as_ref().unwrap().is_empty());
        assert_eq!(saved.capture_questions, Some(limit.clone()));
        assert!(
            !store
                .conversation_voice_capture_reply(
                    100,
                    key,
                    &binding,
                    &id,
                    clip(),
                    true,
                    None,
                    None,
                    None,
                    Some(limit)
                )
                .unwrap()
                .1
        );
        assert!(
            store
                .conversation_voice_capture_reply(
                    100,
                    key,
                    &binding,
                    &id,
                    clip(),
                    true,
                    None,
                    None,
                    None,
                    None
                )
                .is_err()
        );
        let invalid =
            std::collections::BTreeMap::from([("not-an-owned-id".into(), "b".repeat(64))]);
        assert!(
            store
                .conversation_voice_capture_reply(
                    100,
                    key,
                    &binding,
                    &Uuid::now_v7().to_string(),
                    clip(),
                    true,
                    None,
                    None,
                    None,
                    Some(invalid)
                )
                .is_err()
        );
    }

    fn clip() -> ConversationVoice {
        ConversationVoice {
            transcription_profile: None,
            avatar_interrupt: None,
            late: None,
            preserve_original: None,
            audio_sha256: "a".repeat(64),
            mime: "audio/wav".into(),
            capture_stop: None,
            transcription: None,
        }
    }
    fn voice_proof(id: &str) -> crate::voice::TranscriptSource {
        crate::voice::TranscriptSource {
            audio_sha256: "a".repeat(64),
            telegram_file_id: None,
            capture_id: Some(id.into()),
            capture_stop: None,
            configured_transcriber: "synthetic/asr".into(),
            actual_transcriber: None,
            committed_at: now_string(),
            audio_millis: 100,
            preparation_millis: 1,
            transcription_millis: 1,
            interpretation: "machine, not exact written speech".into(),
        }
    }
    #[test]
    fn original_hold_cannot_be_promoted_by_retry_or_downgraded() {
        let (_file, store, key, binding) = setup();
        for held in [false, true] {
            let id = Uuid::now_v7().to_string();
            let mut voice = clip();
            voice.preserve_original = held.then_some(true);
            store
                .conversation_voice_capture(100, key, &binding, &id, voice.clone(), true)
                .unwrap();
            voice.preserve_original = Some(true);
            let promoted = store.conversation_voice_capture(100, key, &binding, &id, voice, true);
            assert_eq!(promoted.is_ok(), held);
            let (retried, new) = store
                .conversation_voice_capture(100, key, &binding, &id, clip(), true)
                .unwrap();
            assert!(!new);
            assert_eq!(
                retried.voice.unwrap().preserve_original,
                held.then_some(true)
            );
        }
    }
    #[test]
    fn capture_stop_is_immutable_device_context_in_native_and_relay_provenance() {
        for reason in ["duration_limit", "audio_flush_unconfirmed"] {
            let (_file, store, key, binding) = setup();
            let id = Uuid::now_v7().to_string();
            let mut limited = clip();
            limited.capture_stop = Some(reason.into());
            store
                .conversation_voice_capture(100, key, &binding, &id, limited.clone(), true)
                .unwrap();
            assert!(
                !store
                    .conversation_voice_capture(100, key, &binding, &id, limited, true)
                    .unwrap()
                    .1
            );
            assert!(
                store
                    .conversation_voice_capture(100, key, &binding, &id, clip(), true)
                    .is_err()
            );
            let saved = store
                .conversation_voice_commit(
                    100,
                    &id,
                    "A plausible complete sentence.",
                    voice_proof(&id),
                )
                .unwrap();
            assert_eq!(saved.text, "A plausible complete sentence.");
            let proof = saved
                .voice
                .as_ref()
                .unwrap()
                .transcription
                .as_ref()
                .unwrap();
            assert_eq!(proof.capture_stop.as_deref(), Some(reason));
            assert!(
                saved
                    .answer_text()
                    .contains("wait for or clarify the continuation")
            );
            assert_eq!(
                store
                    .conversation_input_read(100, key, &id)
                    .unwrap()
                    .voice
                    .unwrap()
                    .capture_stop
                    .as_deref(),
                Some(reason)
            );
            let legacy: ConversationVoice = serde_json::from_value(
                serde_json::json!({"audio_sha256":"a".repeat(64),"mime":"audio/wav"}),
            )
            .unwrap();
            assert!(legacy.capture_stop.is_none());
            assert!(
                serde_json::to_value(legacy)
                    .unwrap()
                    .get("capture_stop")
                    .is_none()
            );
            let mut invalid = clip();
            invalid.capture_stop = Some("complete request".into());
            assert!(invalid.validate().is_err());
        }
    }

    #[test]
    fn voice_failure_is_owned_first_write_only_and_survives_restart_without_replay() {
        use crate::voice::{VoiceFailureDiagnostic as D, VoiceFailureStage as S};
        for committed in [false, true] {
            let (file, store, key, binding) = setup();
            let id = Uuid::now_v7().to_string();
            store
                .conversation_voice_capture_reply(
                    100,
                    key,
                    &binding,
                    &id,
                    clip(),
                    true,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
            if committed {
                store
                    .conversation_voice_commit(100, &id, "Committed original", voice_proof(&id))
                    .unwrap();
                store.conversation_input_finish(100, &id).unwrap();
            }
            let diagnostic = D {
                stage: if committed {
                    S::NativeAdmission
                } else {
                    S::AudioDecode
                },
                interrupted: false,
                completed_only: false,
            };
            store
                .conversation_voice_fail_diagnostic(101, &id, &diagnostic, None)
                .unwrap();
            assert!(
                store
                    .conversation_input_read(100, key, &id)
                    .unwrap()
                    .voice_failure
                    .is_none()
            );
            store
                .conversation_voice_fail_diagnostic(100, &id, &diagnostic, None)
                .unwrap();
            store
                .conversation_voice_fail_diagnostic(
                    100,
                    &id,
                    &D {
                        stage: S::TranscriptionCommand,
                        interrupted: false,
                        completed_only: false,
                    },
                    None,
                )
                .unwrap();
            let input = store.conversation_input_read(100, key, &id).unwrap();
            assert_eq!(input.voice_failure, Some(diagnostic.clone()));
            assert_eq!(
                input.phase,
                if committed {
                    "retained_unsent"
                } else {
                    "preparation_unconfirmed"
                }
            );
            assert_eq!(
                input.text,
                if committed { "Committed original" } else { "" }
            );
            let trace = store.conversation_input_trace(100, key, &id).unwrap();
            assert_eq!(
                trace["voice_failure"],
                serde_json::to_value(&diagnostic).unwrap()
            );
            assert!(store.conversation_input_trace(101, key, &id).is_err());
            drop(store);
            let reopened =
                Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
            let retained = reopened.conversation_input_read(100, key, &id).unwrap();
            assert_eq!(retained.voice_failure, Some(diagnostic));
            assert_eq!(retained.text, input.text);
        }
    }

    #[test]
    fn completed_voice_recovery_claim_is_owned_idempotent_and_preserves_original_order() {
        let (_file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        store
            .conversation_voice_capture_reply(
                100,
                key,
                &binding,
                &id,
                clip(),
                true,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert!(
            !store
                .conversation_voice_resume(100, key, &binding, &id)
                .unwrap()
                .1
        );
        store.conversation_voice_fail(100, &id).unwrap();
        assert!(
            store
                .conversation_voice_resume(100, key, "wrong", &id)
                .is_err()
        );
        assert!(
            store
                .conversation_voice_resume(101, key, &binding, &id)
                .is_err()
        );
        assert!(
            store
                .conversation_voice_resume(100, key, &binding, &id)
                .unwrap()
                .1
        );
        assert!(
            !store
                .conversation_voice_resume(100, key, &binding, &id)
                .unwrap()
                .1
        );
        store
            .conversation_voice_commit(100, &id, "Recovered original", voice_proof(&id))
            .unwrap();
        assert!(
            store
                .conversation_voice_resume(100, key, &binding, &id)
                .is_err()
        );
        let conn = store.conn.lock().unwrap();
        assert_eq!(conn.query_row("SELECT count(*) FROM original_ingress_order WHERE channel='conversation' AND event_id=?1",[&id],|r|r.get::<_,i64>(0)).unwrap(),1);
    }

    #[test]
    fn a_failed_clip_is_transcribed_again_when_the_person_asks_and_only_once() {
        use crate::voice::{
            VoiceFailureCause as F, VoiceFailureClass as C, VoiceFailureDiagnostic as D,
            VoiceFailureStage as S,
        };
        let (_file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        let digest = clip().audio_sha256;
        let again = |human, binding: &str, digest: &str, asked| {
            store.conversation_voice_again(human, key, binding, &id, digest, asked)
        };
        let refusal = || {
            let input = store.conversation_input_read(100, key, &id).unwrap();
            store.conversation_voice_again_refusal(&input).unwrap()
        };
        let asked = || {
            let counts = store.conversation_voice_asked(&["other", &id]).unwrap();
            assert!(counts.keys().all(|counted| *counted == id));
            counts.get(&id).copied().unwrap_or(0)
        };
        let document = || -> String {
            let conn = store.conn.lock().unwrap();
            conn.query_row(
                "SELECT doc FROM conversation_inputs WHERE id=?1",
                [&id],
                |r| r.get(0),
            )
            .unwrap()
        };
        let fail = |stage, class| {
            store
                .conversation_voice_fail_diagnostic(
                    100,
                    &id,
                    &D {
                        stage,
                        interrupted: false,
                        completed_only: false,
                    },
                    Some(&F {
                        exit_status: Some(1),
                        ..F::of(class)
                    }),
                )
                .unwrap();
        };
        store
            .conversation_voice_capture(100, key, &binding, &id, clip(), true)
            .unwrap();
        assert_eq!(refusal(), Some("preparing"));
        fail(S::TranscriptionCommand, C::Network);
        assert_eq!(refusal(), None);
        assert!(again(101, &binding, &digest, 0).is_err());
        assert!(again(100, "wrong", &digest, 0).is_err());
        assert!(again(100, &binding, &"0".repeat(64), 0).is_err());
        // A Stop of before the request does not hold what the person asks now.
        store
            .save_bot_state("stop_admission_epoch:100", "later")
            .unwrap();
        assert!(
            store
                .conversation_voice_resume(100, key, &binding, &id)
                .is_err()
        );
        assert_eq!(asked(), 0);
        let before = document();
        let (claimed, fresh) = again(100, &binding, &digest, 0).unwrap();
        assert!(fresh && claimed.phase == "preparing" && claimed.voice_failure.is_none());
        assert!(!again(100, &binding, &digest, 0).unwrap().1);
        // The new attempt's own reason replaces the earlier one, kept in the audit.
        fail(S::TranscriptionCommand, C::Quota);
        let failed = store.conversation_input_read(100, key, &id).unwrap();
        assert_eq!(failed.voice_failure_cause.unwrap().class, C::Quota);
        assert_eq!(asked(), 1);
        // An earlier release writes the document back without what it does not
        // know, and a move back may bring an earlier one: the count is not there.
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE conversation_inputs SET doc=?1 WHERE id=?2",
                params![before, id],
            )
            .unwrap();
        assert_eq!(asked(), 1);
        // The same request once more was for the failure before this one.
        let (repeated, fresh) = again(100, &binding, &digest, 0).unwrap();
        assert!(!fresh && repeated.phase == "preparation_unconfirmed");
        assert!(!again(100, &binding, &digest, 2).unwrap().1);
        assert!(again(100, &binding, &digest, 1).unwrap().1);
        store
            .conversation_voice_commit(100, &id, "Its words", voice_proof(&id))
            .unwrap();
        assert_eq!(refusal(), Some("transcribed"));
        assert!(!again(100, &binding, &digest, 2).unwrap().1);
        // Delivery not confirmed: the words are kept, the clip is not taken again.
        fail(S::NativeAdmission, C::Other);
        let (kept, fresh) = again(100, &binding, &digest, 2).unwrap();
        assert!(!fresh && kept.phase == "retained_unsent" && kept.text == "Its words");
        let conn = store.conn.lock().unwrap();
        let audit: Vec<String> = conn
            .prepare("SELECT details_json FROM audit_log WHERE action='conversation_voice_again' ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(audit.len(), 2);
        assert!(audit[0].contains("network") && audit[1].contains("network"));
        let plan: String = conn
            .query_row(&format!("EXPLAIN QUERY PLAN {VOICE_ASKED}"), ["[]"], |r| {
                r.get(3)
            })
            .unwrap();
        assert!(
            plan.starts_with("SEARCH audit_log USING INDEX audit_log_voice_again"),
            "{plan}"
        );
    }

    #[test]
    fn a_clip_that_cannot_be_transcribed_again_says_why() {
        use crate::voice::{VoiceFailureDiagnostic as D, VoiceFailureStage as S};
        for (reason, class) in [
            ("silence", None),
            ("silence", Some(crate::voice::VoiceFailureClass::Silence)),
            ("conversation_changed", None),
        ] {
            let (_file, store, key, binding) = setup();
            let id = Uuid::now_v7().to_string();
            store
                .conversation_voice_capture(100, key, &binding, &id, clip(), true)
                .unwrap();
            store
                .conversation_voice_fail_diagnostic(
                    100,
                    &id,
                    &D {
                        stage: if reason == "silence" && class.is_none() {
                            S::AudioSignal
                        } else {
                            S::TranscriptionCommand
                        },
                        interrupted: false,
                        completed_only: false,
                    },
                    class
                        .map(|class| crate::voice::VoiceFailureCause {
                            exit_status: Some(1),
                            ..crate::voice::VoiceFailureCause::of(class)
                        })
                        .as_ref(),
                )
                .unwrap();
            if reason == "conversation_changed" {
                store.set_session_codex_thread(key, "other-native").unwrap();
            }
            let page = store.conversation_input_page(100, key, 0, true).unwrap();
            let (input, fresh) = store
                .conversation_voice_again(
                    100,
                    key,
                    page["binding"].as_str().unwrap(),
                    &id,
                    &clip().audio_sha256,
                    0,
                )
                .unwrap();
            assert!(!fresh && input.phase == "preparation_unconfirmed");
            assert_eq!(
                store.conversation_voice_again_refusal(&input).unwrap(),
                Some(reason)
            );
        }
    }

    #[test]
    fn durable_task_reply_is_untrusted_context_not_a_question_answer_or_completion() {
        let (_file, store, key, binding) = setup();
        let hint = ConversationReply {
            source: format!("task:{}", "a".repeat(32)),
            revision: "b".repeat(64),
            context_only: true,
        };
        let (input, _) = store
            .conversation_input_capture_reply(
                100,
                key,
                &binding,
                &Uuid::now_v7().to_string(),
                "Here is what I observed",
                Some(hint.clone()),
            )
            .unwrap();
        assert_eq!(input.text, "Here is what I observed");
        assert_eq!(input.reply, Some(hint.clone()));
        assert!(input.focus.is_none());
        assert!(input.rendered().contains("human_task"));
        assert!(
            input
                .rendered()
                .contains("not prove task ownership, human completion")
        );
        assert!(
            store
                .conversation_input_capture_reply(
                    100,
                    key,
                    &binding,
                    &Uuid::now_v7().to_string(),
                    "An explicit native answer",
                    Some(ConversationReply {
                        context_only: false,
                        ..hint.clone()
                    })
                )
                .is_err()
        );
        assert!(
            store
                .conversation_input_capture_reply(
                    100,
                    key,
                    &binding,
                    &Uuid::now_v7().to_string(),
                    "Bad hint",
                    Some(ConversationReply {
                        source: "task:not-an-id".into(),
                        ..hint
                    })
                )
                .is_err()
        );
    }

    #[test]
    fn avatar_interrupt_is_a_frozen_complete_openai_original() {
        let (_file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        let mut voice = clip();
        voice.avatar_interrupt = Some(true);
        assert!(voice.validate().is_err());
        voice.transcription_profile = Some("openai-live".into());
        voice.capture_stop = Some("duration_limit".into());
        assert!(voice.validate().is_err());
        voice.capture_stop = None;
        let (input, fresh) = store
            .conversation_voice_capture(100, key, &binding, &id, voice.clone(), true)
            .unwrap();
        assert!(fresh);
        assert_eq!(input.voice.unwrap().avatar_interrupt, Some(true));
        assert!(
            !store
                .conversation_voice_capture(100, key, &binding, &id, voice.clone(), true)
                .unwrap()
                .1
        );
        voice.avatar_interrupt = None;
        assert!(
            store
                .conversation_voice_capture(100, key, &binding, &id, voice, true)
                .is_err()
        );
    }

    #[test]
    fn voice_transcription_profile_is_part_of_the_immutable_original() {
        let (_file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        let mut voice = clip();
        voice.transcription_profile = Some("openai".into());
        let (original, fresh) = store
            .conversation_voice_capture(100, key, &binding, &id, voice.clone(), true)
            .unwrap();
        assert!(fresh);
        assert_eq!(
            original.voice.unwrap().transcription_profile.as_deref(),
            Some("openai")
        );
        voice.transcription_profile = None;
        assert!(
            store
                .conversation_voice_capture(100, key, &binding, &id, voice, true)
                .is_err()
        );
    }

    #[test]
    fn a_recording_is_of_where_it_was_first_captured_whoever_repeats_it() {
        use crate::client_surface::{ClientSurface, Device, Surface};
        let (_file, store, key, binding) = setup();
        let phone = Some(ClientSurface {
            surface: Surface::Daimonapp,
            device: Some(Device::Phone),
        });
        let capture = |id: &str, client| {
            store
                .conversation_voice_capture_files(
                    100,
                    key,
                    &binding,
                    id,
                    clip(),
                    true,
                    None,
                    None,
                    None,
                    None,
                    Vec::new(),
                    true,
                    None,
                    client,
                )
                .unwrap()
        };
        // The browser names nothing in a recording: that is known too, and stays.
        for (first, then, line) in [
            (phone, None, "From: DaimonApp (phone)"),
            (
                phone,
                Some(ClientSurface::TELEGRAM),
                "From: DaimonApp (phone)",
            ),
            (None, phone, "From: voice"),
        ] {
            let id = Uuid::now_v7().to_string();
            assert!(capture(&id, first).1);
            let (again, fresh) = capture(&id, then);
            assert!(!fresh);
            assert_eq!(again.client, first);
            let ready = store
                .conversation_voice_commit(100, &id, "Lo que dije", voice_proof(&id))
                .unwrap();
            assert!(ready.voice.is_some());
            assert_eq!(ready.client_surface().unwrap().line(), line);
        }
    }

    #[test]
    fn voice_capture_precedes_later_text_and_cannot_admit_partial_or_replaced_source() {
        let (_file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        let (pending, fresh) = store
            .conversation_voice_capture(100, key, &binding, &id, clip(), true)
            .unwrap();
        assert!(fresh);
        assert_eq!(pending.phase, "preparing");
        assert!(pending.text.is_empty());
        assert!(store.conversation_input_event(100, &id, E::Queue).is_err());
        assert!(store.conversation_input_validate(100, &id).is_err());
        store.conversation_voice_validate(100, &id).unwrap();
        let later = Uuid::now_v7().to_string();
        store
            .conversation_input_capture(100, key, &binding, &later, "Use the later correction")
            .unwrap();
        let mut wrong = voice_proof(&id);
        wrong.audio_sha256 = "b".repeat(64);
        assert!(
            store
                .conversation_voice_commit(100, &id, "Wrong source", wrong)
                .is_err()
        );
        let ready = store
            .conversation_voice_commit(
                100,
                &id,
                "Earlier automatic interpretation",
                voice_proof(&id),
            )
            .unwrap();
        assert_eq!(ready.phase, "retained");
        assert!(ready.rendered().contains("not verified written speech"));
        store.conversation_input_event(100, &id, E::Queue).unwrap();
        let original = store
            .conversation_voice_capture(100, key, &binding, &id, clip(), true)
            .unwrap();
        assert!(!original.1);
        assert_eq!(original.0.phase, "queued");
        assert!(
            store
                .conversation_input_capture(
                    100,
                    key,
                    &binding,
                    &id,
                    "Earlier automatic interpretation"
                )
                .is_err()
        );
        let mut changed = clip();
        changed.audio_sha256 = "b".repeat(64);
        assert!(
            store
                .conversation_voice_capture(100, key, &binding, &id, changed, true)
                .is_err()
        );
        let order:Vec<String>=store.conn.lock().unwrap().prepare("SELECT event_id FROM original_ingress_order WHERE channel='conversation' ORDER BY id").unwrap().query_map([],|r|r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        assert_eq!(order, vec![id, later]);
    }
    #[test]
    fn voice_authority_retires_during_preparation_and_restart_never_replays_asr() {
        let (file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        store
            .conversation_voice_capture(100, key, &binding, &id, clip(), true)
            .unwrap();
        store.conn.lock().unwrap().execute_batch("UPDATE users SET allowed=0 WHERE tg_user_id=100; UPDATE users SET allowed=1 WHERE tg_user_id=100;").unwrap();
        assert!(store.conversation_voice_validate(100, &id).is_err());
        assert!(
            store
                .conversation_voice_commit(100, &id, "Late result", voice_proof(&id))
                .is_err()
        );
        let pending = Uuid::now_v7().to_string();
        assert!(
            store
                .conversation_voice_capture(100, key, &binding, &pending, clip(), true)
                .is_err()
        );
        let binding = store.conversation_request_binding(100, key).unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        store
            .conversation_voice_capture(100, key, &binding, &pending, clip(), true)
            .unwrap();
        let held = Uuid::now_v7().to_string();
        assert_eq!(
            store
                .conversation_voice_capture(100, key, &binding, &held, clip(), false)
                .unwrap()
                .0
                .phase,
            "retained_unsent"
        );
        assert!(store.conversation_voice_validate(100, &held).is_err());
        drop(store);
        let reopened = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        assert_eq!(
            reopened
                .conversation_input_read(100, key, &pending)
                .unwrap()
                .phase,
            "preparation_unconfirmed"
        );
        assert!(reopened.conversation_voice_validate(100, &pending).is_err());
        assert!(
            reopened
                .conversation_voice_commit(100, &pending, "No replay", voice_proof(&pending))
                .is_err()
        );
    }

    #[test]
    fn voice_cleanup_settles_post_commit_and_queued_fences_without_reversing_acceptance() {
        let (_file, store, key, binding) = setup();
        let ids: Vec<_> = (0..3).map(|_| Uuid::now_v7().to_string()).collect();
        for id in &ids {
            store
                .conversation_voice_capture(100, key, &binding, id, clip(), true)
                .unwrap();
            store
                .conversation_voice_commit(100, id, "Final interpretation", voice_proof(id))
                .unwrap();
        }
        for id in &ids[1..] {
            store.conversation_input_event(100, id, E::Queue).unwrap();
        }
        let local = turn(&store, key);
        store
            .conversation_input_event(
                100,
                &ids[2],
                E::Begin {
                    local_turn: local,
                    steer: true,
                },
            )
            .unwrap();
        store
            .conversation_input_event(100, &ids[2], E::Accepted { local_turn: local })
            .unwrap();
        store
            .save_bot_state("native_writer_hold:100:1", "synthetic-hold")
            .unwrap();
        assert!(
            store
                .conversation_input_event(100, &ids[0], E::Queue)
                .is_err()
        );
        for id in &ids {
            store.conversation_voice_fail(100, id).unwrap();
        }
        for id in &ids[..2] {
            assert_eq!(
                store.conversation_input_read(100, key, id).unwrap().phase,
                "retained_unsent"
            );
        }
        assert_eq!(
            store
                .conversation_input_read(100, key, &ids[2])
                .unwrap()
                .phase,
            "accepted"
        );
    }

    #[test]
    fn input_history_is_bounded_owned_and_survives_rebinding() {
        let (_file, store, key, binding) = setup();
        let mut ids = Vec::new();
        for n in 0..10 {
            let id = Uuid::now_v7().to_string();
            store
                .conversation_input_capture(100, key, &binding, &id, &format!("Message {n}"))
                .unwrap();
            ids.push(id);
        }
        let page = store.conversation_input_page(100, key, 0, true).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 8);
        assert_eq!(page["items"][0]["id"], ids[9]);
        assert_eq!(page["more"], true);
        let prior = store
            .conversation_input_page(100, key, page["cursor"].as_i64().unwrap(), true)
            .unwrap();
        assert_eq!(prior["items"].as_array().unwrap().len(), 2);
        assert_eq!(prior["items"][1]["id"], ids[0]);
        assert_eq!(prior["more"], false);
        let forward = store
            .conversation_input_page(
                100,
                key,
                prior["items"][1]["sequence"].as_i64().unwrap(),
                false,
            )
            .unwrap();
        assert_eq!(forward["items"][0]["id"], ids[1]);
        assert_eq!(forward["items"].as_array().unwrap().len(), 8);
        assert_eq!(forward["more"], true);
        assert!(forward["newest"].as_i64().unwrap() < page["newest"].as_i64().unwrap());
        assert!(store.conversation_input_page(101, key, 0, true).is_err());
        assert!(store.conversation_input_page(100, key, -1, true).is_err());
        store
            .set_session_codex_thread(key, "replacement-native")
            .unwrap();
        let changed = store.conversation_input_page(100, key, 0, true).unwrap();
        assert_ne!(changed["binding"], page["binding"]);
        assert_eq!(changed["items"][0]["retired"], true);
        assert_eq!(changed["items"][0]["native_binding_current"], false);
    }

    fn turn(store: &Store, key: SessionKey) -> i64 {
        let session = store.get_session(key).unwrap().unwrap();
        let local = store
            .record_turn_started(
                session.id,
                &TurnRequest {
                    session_key: key,
                    from_user_id: 100,
                    prompt: "Original".into(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap();
        store
            .record_turn_native_thread(local, "entry-native")
            .unwrap();
        local
    }

    #[test]
    fn accepted_web_original_has_one_secondary_echo_without_another_submission() {
        use ConversationInputEvent as E;
        let (_file, store, key, binding) = setup();
        store
            .save_bot_state(
                "telegram_entry_projection",
                &serde_json::json!([100, key.chat_id, key.thread_id]).to_string(),
            )
            .unwrap();
        let id = Uuid::now_v7().to_string();
        store
            .conversation_input_capture(100, key, &binding, &id, "Exact app original")
            .unwrap();
        store.conversation_input_event(100, &id, E::Queue).unwrap();
        let local = turn(&store, key);
        store.topic_projection_register(local, 100, key).unwrap();
        store
            .conversation_input_event(
                100,
                &id,
                E::Begin {
                    local_turn: local,
                    steer: false,
                },
            )
            .unwrap();
        assert!(store.topic_publication_claim(key, 100).unwrap().is_none());
        for _ in 0..2 {
            store
                .conversation_input_event(100, &id, E::Accepted { local_turn: local })
                .unwrap();
        }
        let echo = store.topic_publication_claim(key, 100).unwrap().unwrap();
        assert_eq!(echo.body, "You · app\n\nExact app original");
        assert_eq!(echo.local_turn, local);
        assert_eq!(
            store.topic_publication_inventory(100).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        store.topic_publication_release(echo.id).unwrap();
        store.set_session_codex_thread(key, "replacement").unwrap();
        assert!(store.topic_publication_claim(key, 100).unwrap().is_none());
    }

    #[test]
    fn deploy_canary_original_is_recorded_but_never_echoed_to_telegram() {
        use ConversationInputEvent as E;
        let (_file, store, key, binding) = setup();
        store
            .save_bot_state(
                "telegram_entry_projection",
                &serde_json::json!([100, key.chat_id, key.thread_id]).to_string(),
            )
            .unwrap();
        let id = Uuid::now_v7().to_string();
        let (mut input, _) = store
            .conversation_input_capture(100, key, &binding, &id, "#Canary canary-0123")
            .unwrap();
        let canary: crate::client_surface::ClientSurface =
            serde_json::from_str(r#"{"surface":"deploy-canary"}"#).unwrap();
        store
            .conversation_input_record_client(&mut input, Some(canary))
            .unwrap();
        store.conversation_input_event(100, &id, E::Queue).unwrap();
        let local = turn(&store, key);
        store.topic_projection_register(local, 100, key).unwrap();
        store
            .conversation_input_event(
                100,
                &id,
                E::Begin {
                    local_turn: local,
                    steer: false,
                },
            )
            .unwrap();
        store
            .conversation_input_event(100, &id, E::Accepted { local_turn: local })
            .unwrap();
        assert!(store.topic_publication_claim(key, 100).unwrap().is_none());
        assert_eq!(
            store.conversation_input_read(100, key, &id).unwrap().client,
            Some(canary)
        );
    }

    #[test]
    fn exact_original_survives_reconnect_without_a_telegram_update_or_second_submission() {
        let (_file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        let original = "  Keep this exact message.\n¿Y la corrección? 🦉 ";
        let (input, fresh) = store
            .conversation_input_capture(100, key, &binding, &id, original)
            .unwrap();
        assert!(fresh);
        assert_eq!(input.text, original);
        assert!(
            !store
                .conversation_input_capture(100, key, &binding, &id, original)
                .unwrap()
                .1
        );
        assert!(
            store
                .conversation_input_capture(100, key, &binding, &id, "Edited")
                .is_err()
        );
        assert!(
            store
                .conversation_input_capture(101, key, &binding, &id, original)
                .is_err()
        );
        assert!(
            store
                .conversation_input_capture(100, key, "stale", &id, original)
                .is_err()
        );
        store.conversation_input_event(100, &id, E::Queue).unwrap();
        assert!(store.conversation_input_event(100, &id, E::Queue).is_err());
        let local = turn(&store, key);
        store
            .conversation_input_event(
                100,
                &id,
                E::Begin {
                    local_turn: local,
                    steer: true,
                },
            )
            .unwrap();
        assert!(
            store
                .conversation_input_event(
                    100,
                    &id,
                    E::Accepted {
                        local_turn: local + 1
                    }
                )
                .is_err()
        );
        store
            .conversation_input_event(100, &id, E::Accepted { local_turn: local })
            .unwrap();
        let (again, fresh) = store
            .conversation_input_capture(100, key, &binding, &id, original)
            .unwrap();
        assert!(!fresh);
        assert_eq!(again.phase, "accepted");
        assert_eq!(again.local_turn, Some(local));
        assert!(store.conversation_input_event(100, &id, E::Queue).is_err());
        let conn = store.conn.lock().unwrap();
        assert_eq!(
            conn.query_row("SELECT count(*) FROM incoming_updates", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn private_matrix_pins_destination_and_keeps_unconfirmed_submission_on_restart() {
        use crate::interaction::MatrixDestination;
        let (file, store, key, binding) = setup();
        let body = |name: &str| MatrixDestination::Body {
            being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
            embodiment_id: format!("embodiment:{name}"),
        };
        let sender = body("sender");
        let receiver = body("claude");
        let id = Uuid::now_v7().to_string();
        let (input, fresh) = store
            .conversation_private_matrix_capture(
                100,
                key,
                &binding,
                &id,
                "Exact input",
                &sender,
                &receiver,
                false,
                None,
            )
            .unwrap();
        assert!(fresh);
        assert!(store.conversation_input_event(100, &id, E::Queue).is_err());
        assert!(
            store
                .conversation_private_matrix_capture(
                    100,
                    key,
                    &binding,
                    &id,
                    "Exact input",
                    &sender,
                    &body("other"),
                    false,
                    None
                )
                .is_err()
        );
        assert!(
            store
                .conversation_private_matrix_capture(
                    100,
                    key,
                    &binding,
                    &id,
                    "Exact input",
                    &sender,
                    &receiver,
                    true,
                    None
                )
                .is_err()
        );
        assert!(
            store
                .conversation_private_matrix_claim(100, key, &id)
                .unwrap()
        );
        assert!(
            !store
                .conversation_private_matrix_claim(100, key, &id)
                .unwrap()
        );
        drop(store);
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (seen, fresh) = store
            .conversation_private_matrix_capture(
                100,
                key,
                &binding,
                &id,
                "Exact input",
                &sender,
                &receiver,
                false,
                None,
            )
            .unwrap();
        assert!(!fresh);
        assert_eq!(seen.phase, "uncertain");
        assert_eq!(seen.private_matrix, input.private_matrix);
        assert!(
            !store
                .conversation_private_matrix_claim(100, key, &id)
                .unwrap()
        );
    }

    /// So many requests may be open at a time, not in a lifetime: whoever loops
    /// is stopped, and each one that ends makes room for another.
    #[test]
    fn matrix_requests_are_bounded_while_they_are_open() {
        use crate::interaction::ForegroundEngine;
        use crate::store::matrix::foreground::WeAttempt;
        use crate::store::{MatrixAuthor, WeOriginal, WePhase};
        use serde_json::json;
        let (_file, store, key, _) = setup();
        let source = MatrixAuthor {
            being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
            embodiment_id: "embodiment:receiver".into(),
        };
        let start = |commission: bool| {
            let original = WeOriginal {
                schema: "daimon-gateway.matrix-we-original/v1".into(),
                event_id: Uuid::now_v7().to_string(),
                author: "embodiment:sender".into(),
                thread_id: Uuid::now_v7().to_string(),
                receipt_event_id: Uuid::now_v7().to_string(),
                text: "Synthetic input".into(),
            };
            let kept = commission.then(|| json!({"conversation": "100:8"}));
            let engine = ForegroundEngine::Claude;
            store.we_start(
                100,
                key,
                engine,
                source.clone(),
                json!({}),
                original,
                None,
                kept,
            )
        };
        let end = |attempt: &WeAttempt| {
            let why = json!({"reason": "fixture"});
            let (from, to) = (WePhase::Starting, WePhase::Rejected);
            assert!(
                store
                    .we_transition(100, key, attempt, from, to, why)
                    .unwrap()
            );
        };
        for n in 0..70 {
            end(&start(n % 2 == 0).unwrap().unwrap());
        }
        let open: Vec<_> = (0..64).map(|_| start(true).unwrap().unwrap()).collect();
        let full = start(true).err().unwrap();
        assert!(full.to_string().contains("at capacity"), "{full:#}");
        end(&open[0]);
        assert!(start(true).unwrap().is_some());
    }

    #[test]
    fn private_claude_resumes_only_the_latest_confirmed_native_session_after_restart() {
        use crate::interaction::{ForegroundEngine, MatrixDestination};
        use crate::store::{MatrixAuthor, WeOriginal, WePhase};
        use serde_json::json;
        let (file, store, key, binding) = setup();
        let body = |name: &str| MatrixDestination::Body {
            being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
            embodiment_id: format!("embodiment:{name}"),
        };
        let sender = body("sender");
        let receiver = body("claude");
        let source = MatrixAuthor {
            being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
            embodiment_id: "embodiment:claude".into(),
        };
        let start = |store: &Store| {
            let id = Uuid::now_v7().to_string();
            let (input, _) = store
                .conversation_private_matrix_capture(
                    100,
                    key,
                    &binding,
                    &id,
                    "Synthetic input",
                    &sender,
                    &receiver,
                    true,
                    None,
                )
                .unwrap();
            let selection = input.private_matrix.as_ref().unwrap();
            let original = WeOriginal {
                schema: "daimon-gateway.matrix-we-original/v1".into(),
                event_id: Uuid::now_v7().to_string(),
                author: "embodiment:sender".into(),
                thread_id: selection.thread_id.clone(),
                receipt_event_id: Uuid::now_v7().to_string(),
                text: input.text.clone(),
            };
            assert!(
                store
                    .conversation_private_matrix_claim(100, key, &id)
                    .unwrap()
            );
            store
                .conversation_private_matrix_record_origin(
                    100,
                    key,
                    &id,
                    Some(PrivateMatrixOrigin {
                        message_id: original.event_id.clone(),
                        receipt_event_id: original.receipt_event_id.clone(),
                        message_hash: "a".repeat(64),
                    }),
                )
                .unwrap();
            let attempt = store
                .we_start(
                    100,
                    key,
                    ForegroundEngine::Claude,
                    source.clone(),
                    json!({"fixture": "body"}),
                    original.clone(),
                    Some(&input),
                    None,
                )
                .unwrap()
                .unwrap();
            let native = attempt.resume.as_ref().map_or_else(
                || Uuid::new_v4().to_string(),
                |prior| prior.session_id.clone(),
            );
            let declare_exposure = || {
                store.we_transition(
                    100,
                    key,
                    &attempt,
                    WePhase::Starting,
                    WePhase::ProviderExposed,
                    json!({"native_session_id": native, "native_session_scope": "a".repeat(64)}),
                )
            };
            if attempt.resume.is_some() {
                // Simulate another Gateway taking the SQLite writer lease
                // after selection but before this old worker's commit.
                let conn = rusqlite::Connection::open(file.path()).unwrap();
                conn.execute(
                    "UPDATE app_instance_lock SET instance_id='successor' WHERE key='main'",
                    [],
                )
                .unwrap();
                assert!(!declare_exposure().unwrap());
                conn.execute(
                    "UPDATE app_instance_lock SET instance_id=?1 WHERE key='main'",
                    [&store.instance_id],
                )
                .unwrap();
            }
            assert!(declare_exposure().unwrap());
            (id, original, attempt, native)
        };
        let (id, original, attempt, native) = start(&store);
        assert!(attempt.resume.is_none());
        let reply = WeOriginal {
            schema: original.schema,
            event_id: Uuid::now_v7().to_string(),
            author: source.embodiment_id.clone(),
            thread_id: original.thread_id,
            receipt_event_id: Uuid::now_v7().to_string(),
            text: "Synthetic reply".into(),
        };
        for (from, to, outcome) in [
            (
                WePhase::ProviderExposed,
                WePhase::Returning,
                json!({"text": reply.text}),
            ),
            (
                WePhase::Returning,
                WePhase::Delivered,
                json!({"message_id": reply.event_id}),
            ),
        ] {
            assert!(
                store
                    .we_transition(100, key, &attempt, from, to, outcome)
                    .unwrap()
            );
        }
        store
            .conversation_private_matrix_record_reply(100, key, &id, reply)
            .unwrap();
        drop(store);
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (interrupted_id, _, continuation, _) = start(&store);
        assert_eq!(continuation.resume.as_ref().unwrap().session_id, native);
        assert_ne!(continuation.session_id, attempt.session_id);
        // Lose the process after authorization. The next original must not
        // reopen the transcript that may contain the interrupted turn.
        drop(store);
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let lost = store
            .conversation_input_read(100, key, &interrupted_id)
            .unwrap();
        assert_eq!(lost.phase, "matrix_received");
        assert_eq!(
            store.conversation_input_projected_phase(&lost).unwrap(),
            "claude_unconfirmed"
        );
        let (_, _, successor, _) = start(&store);
        assert!(successor.resume.is_none());
        assert_ne!(successor.session_id, continuation.session_id);
    }

    #[test]
    fn restart_retains_known_unsent_and_uncertain_inputs_without_rearming_them() {
        let (file, store, key, binding) = setup();
        let queued = Uuid::now_v7().to_string();
        let sent = Uuid::now_v7().to_string();
        for id in [&queued, &sent] {
            store
                .conversation_input_capture(100, key, &binding, id, "Retain original")
                .unwrap();
            store.conversation_input_event(100, id, E::Queue).unwrap();
        }
        let local = turn(&store, key);
        store
            .conversation_input_event(
                100,
                &sent,
                E::Begin {
                    local_turn: local,
                    steer: false,
                },
            )
            .unwrap();
        drop(store);
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        assert_eq!(
            store
                .conversation_input_read(100, key, &queued)
                .unwrap()
                .phase,
            "retained_unsent"
        );
        assert_eq!(
            store
                .conversation_input_read(100, key, &sent)
                .unwrap()
                .phase,
            "uncertain"
        );
        assert!(
            store
                .conversation_input_event(100, &queued, E::Queue)
                .is_err()
        );
        assert!(
            store
                .conversation_input_event(100, &sent, E::Queue)
                .is_err()
        );
        assert!(
            !store
                .conversation_input_capture(100, key, &binding, &sent, "Retain original")
                .unwrap()
                .1
        );
    }

    #[test]
    fn retired_epochs_and_bindings_never_revive_but_observed_receipts_are_retained() {
        let (_file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        store
            .conversation_input_capture(100, key, &binding, &id, "Correct the work")
            .unwrap();
        store.conversation_input_event(100, &id, E::Queue).unwrap();
        let local = turn(&store, key);
        store
            .conversation_input_event(
                100,
                &id,
                E::Begin {
                    local_turn: local,
                    steer: true,
                },
            )
            .unwrap();
        store
            .save_bot_state("stop_admission_epoch:100", "new-human-admission-generation")
            .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE users SET allowed=0 WHERE tg_user_id=100", [])
            .unwrap();
        // An actual native acknowledgment remains evidence after grant revocation.
        let observed = store
            .conversation_input_event(100, &id, E::Accepted { local_turn: local })
            .unwrap();
        assert_eq!(observed.phase, "accepted");
        assert!(store.conversation_input_read(100, key, &id).is_err());
        store
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE users SET allowed=1 WHERE tg_user_id=100", [])
            .unwrap();
        assert!(eligible_on(&store.conn.lock().unwrap(), &observed).is_err());
        store
            .set_session_codex_thread(key, "different-native")
            .unwrap();
        assert_eq!(
            store.conversation_input_read(100, key, &id).unwrap().native,
            "entry-native"
        );
        assert!(
            store
                .conversation_input_capture(
                    100,
                    key,
                    &binding,
                    &Uuid::now_v7().to_string(),
                    "New message"
                )
                .is_err()
        );
    }

    #[test]
    fn restored_grant_or_binding_cannot_revive_an_original_input() {
        for change in ["clear", "revoke"] {
            let (_file, store, key, binding) = setup();
            let id = Uuid::now_v7().to_string();
            store
                .conversation_input_capture(100, key, &binding, &id, "Keep original authority")
                .unwrap();
            store.conversation_input_event(100, &id, E::Queue).unwrap();
            if change == "clear" {
                store.clear_session_conversation(key).unwrap();
                store.set_session_codex_thread(key, "entry-native").unwrap();
            } else {
                let conn = store.conn.lock().unwrap();
                conn.execute("UPDATE users SET allowed=0 WHERE tg_user_id=100", [])
                    .unwrap();
                conn.execute("UPDATE users SET allowed=1 WHERE tg_user_id=100", [])
                    .unwrap();
            }
            assert!(
                store
                    .conversation_input_read(100, key, &id)
                    .unwrap()
                    .retired
            );
            assert!(store.conversation_input_validate(100, &id).is_err());
        }
    }

    #[test]
    fn deletion_preserves_originals_and_maintenance_hold_prevents_submission() {
        let (_file, store, key, binding) = setup();
        let id = Uuid::now_v7().to_string();
        let (original, _) = store
            .conversation_input_capture(100, key, &binding, &id, "Preserve despite deletion")
            .unwrap();
        store.conversation_input_event(100, &id, E::Queue).unwrap();
        store
            .save_bot_state("native_writer_hold:100:1", "fixture-hold")
            .unwrap();
        assert!(store.conversation_input_validate(100, &id).is_err());
        let local = turn(&store, key);
        assert!(
            store
                .conversation_input_event(
                    100,
                    &id,
                    E::Begin {
                        local_turn: local,
                        steer: true
                    }
                )
                .is_err()
        );
        store.conversation_input_finish(100, &id).unwrap();
        assert_eq!(
            store.conversation_input_read(100, key, &id).unwrap().phase,
            "retained_unsent"
        );
        store.take_bot_state("native_writer_hold:100:1").unwrap();
        let accepted_id = Uuid::now_v7().to_string();
        store
            .conversation_input_capture(100, key, &binding, &accepted_id, "Accepted original")
            .unwrap();
        store
            .conversation_input_event(100, &accepted_id, E::Queue)
            .unwrap();
        store
            .conversation_input_event(
                100,
                &accepted_id,
                E::Begin {
                    local_turn: local,
                    steer: true,
                },
            )
            .unwrap();
        store
            .conversation_input_event(100, &accepted_id, E::Uncertain { local_turn: local })
            .unwrap();
        store
            .conversation_input_event(100, &accepted_id, E::Accepted { local_turn: local })
            .unwrap();
        store.delete_session(key).unwrap();
        let retained = read_on(&store.conn.lock().unwrap(), &id, 100).unwrap();
        assert_eq!(retained.text, original.text);
        assert!(retained.retired);
        let accepted = read_on(&store.conn.lock().unwrap(), &accepted_id, 100).unwrap();
        assert!(accepted.retired);
        assert_eq!(accepted.phase, "accepted");
        assert_eq!(accepted.local_turn, Some(local));
        let new = store
            .ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap();
        store.set_session_codex_thread(key, "entry-native").unwrap();
        assert_ne!(new.id, original.session);
        assert!(store.conversation_input_validate(100, &id).is_err());
    }

    #[test]
    fn proven_unsent_initial_packet_retains_its_corrections_without_replay() {
        let (_file, store, key, binding) = setup();
        let local = turn(&store, key);
        let mut ids = vec![];
        for steer in [false, true] {
            let id = Uuid::now_v7().to_string();
            store
                .conversation_input_capture(100, key, &binding, &id, "Original awaiting submission")
                .unwrap();
            store.conversation_input_event(100, &id, E::Queue).unwrap();
            store
                .conversation_input_event(
                    100,
                    &id,
                    E::Begin {
                        local_turn: local,
                        steer,
                    },
                )
                .unwrap();
            ids.push(id);
        }
        store
            .conversation_input_event(100, &ids[1], E::Uncertain { local_turn: local })
            .unwrap();
        store.conversation_inputs_not_submitted(100, local).unwrap();
        for id in ids {
            assert_eq!(
                store.conversation_input_read(100, key, &id).unwrap().phase,
                "retained_unsent"
            );
            assert!(store.conversation_input_event(100, &id, E::Queue).is_err());
        }
    }

    #[test]
    fn return_selection_follows_native_context_across_turns_restart_and_recreation() {
        let (file, store, key, binding) = setup();
        let first = turn(&store, key);
        assert!(!store.conversation_turn_return(first).unwrap());
        let id = Uuid::now_v7().to_string();
        store
            .conversation_input_capture(
                100,
                key,
                &binding,
                &id,
                "Continue through this conversation",
            )
            .unwrap();
        store.conversation_input_event(100, &id, E::Queue).unwrap();
        assert!(store.conversation_turn_return(first).unwrap());
        drop(store);
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let second = turn(&store, key);
        assert!(store.conversation_turn_return(second).unwrap());
        store.delete_session(key).unwrap();
        store
            .ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap();
        store.set_session_codex_thread(key, "entry-native").unwrap();
        assert!(store.conversation_turn_return(turn(&store, key)).unwrap());
        assert!(store.conversation_turn_return(first).unwrap());
        store
            .set_session_codex_thread(key, "a-new-context")
            .unwrap();
        let new = store.get_session(key).unwrap().unwrap();
        let local = store
            .record_turn_started(
                new.id,
                &TurnRequest {
                    session_key: key,
                    from_user_id: 100,
                    prompt: "A new context".into(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap();
        store
            .record_turn_native_thread(local, "a-new-context")
            .unwrap();
        assert!(!store.conversation_turn_return(local).unwrap());
    }
    #[test]
    fn canonical_original_routes_and_creates_without_telegram_identity() {
        use crate::interaction::{InputReference, RequestRelation};
        let (_file, store, entry, binding) = setup();
        let local = turn(&store, entry);
        let closed = tokio_util::sync::CancellationToken::new();
        let worker = SessionKey::new(100, Some(7));
        let row = store
            .ensure_session(worker, 100, &super::super::tests::defaults())
            .unwrap();
        store
            .set_session_codex_thread(worker, "worker-native")
            .unwrap();
        let mut refs = vec![];
        for text in [
            "  Route this exact canonical original.  ",
            "Create this independent canonical task.",
        ] {
            let id = Uuid::now_v7().to_string();
            store
                .conversation_input_capture(100, entry, &binding, &id, text)
                .unwrap();
            store.conversation_input_event(100, &id, E::Queue).unwrap();
            store
                .conversation_input_event(
                    100,
                    &id,
                    E::Begin {
                        local_turn: local,
                        steer: false,
                    },
                )
                .unwrap();
            store
                .conversation_input_event(100, &id, E::Accepted { local_turn: local })
                .unwrap();
            refs.push(InputReference::Conversation(id));
        }
        let (mut source, message) = store
            .interaction_entry_original(entry, 100, "entry-native", &refs[0], "telegram:fixture")
            .unwrap();
        assert!(message.is_none());
        assert_eq!(source.channel, "conversation");
        assert!(source.update_id.is_none());
        assert!(source.origin.message_id.is_none());
        source.target_sessions = vec![row.id];
        let admitted = store
            .interaction_admit_entry_plan(
                entry,
                100,
                "entry-native",
                &source,
                &[(worker, RequestRelation::New)],
                &closed,
            )
            .unwrap();
        assert!(admitted[0].1);
        assert_eq!(admitted[0].0.admission_epoch.as_deref(), Some("initial"));
        assert!(
            store
                .interaction_original_allowed(&admitted[0].0.id, 100)
                .unwrap()
        );
        let evidence = store
            .interaction_original_provenance(&admitted[0].0.id, 100)
            .unwrap();
        assert_eq!(evidence["input_ref"], refs[0].event());
        assert!(evidence["capture_order"].as_i64().unwrap() > 0);

        assert!(
            !store
                .interaction_admit_entry_plan(
                    entry,
                    100,
                    "entry-native",
                    &source,
                    &[(worker, RequestRelation::New)],
                    &closed
                )
                .unwrap()[0]
                .1
        );
        source.text = "A forged replacement".into();
        assert!(
            store
                .interaction_admit_entry_plan(
                    entry,
                    100,
                    "entry-native",
                    &source,
                    &[(worker, RequestRelation::New)],
                    &closed
                )
                .is_err()
        );
        let (operation, fresh) = store
            .interaction_prepare_creation(
                entry,
                100,
                "entry-native",
                refs[1].clone(),
                "Gamma",
                "A distinct canonical task",
                &serde_json::json!({"sources":[]}),
                &closed,
            )
            .unwrap();
        assert!(fresh);
        let id = operation["id"].as_str().unwrap();
        store.interaction_creation_start(id, 100).unwrap();
        store.interaction_creation_topic(id, 100, 77).unwrap();
        let target = SessionKey::new(100, Some(77));
        store
            .ensure_session(target, 100, &super::super::tests::defaults())
            .unwrap();
        store.set_session_codex_thread(target, "temporary").unwrap();
        store.clear_session_conversation(target).unwrap();
        let created = store
            .interaction_creation_finish(id, 100, "telegram:fixture", None)
            .unwrap();
        let original = store.interaction_source(&created.id, 100).unwrap();
        assert_eq!(original.channel, "conversation");
        assert!(original.update_id.is_none());
        assert!(original.origin.message_id.is_none());
        assert_eq!(original.event_id, refs[1].event());
        assert_eq!(
            store
                .interaction_creation_for_input(entry, 100, refs[1].clone())
                .unwrap()["phase"],
            "ready"
        );
        store
            .save_bot_state("stop_admission_epoch:100", "later-epoch")
            .unwrap();
        assert!(
            !store
                .interaction_original_allowed(&admitted[0].0.id, 100)
                .unwrap()
        );
        assert!(
            store
                .interaction_bind_epoch(&admitted[0].0.id, 100, "later-epoch")
                .is_err()
        );
        store
            .save_bot_state("stop_admission_epoch:100", "initial")
            .unwrap();
        store.clear_session_conversation(entry).unwrap();
        store
            .set_session_codex_thread(entry, "entry-native")
            .unwrap();
        assert!(
            !store
                .interaction_original_allowed(&admitted[0].0.id, 100)
                .unwrap()
        );
        let conn = store.conn.lock().unwrap();
        assert_eq!(
            conn.query_row("SELECT count(*) FROM incoming_updates", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            conn.query_row(
                "SELECT typeof(input_update) FROM interaction_creations",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "text"
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            0
        );
    }
    #[test]
    fn receiver_capture_order_spans_channels_and_never_infers_legacy_order() {
        let (file, store, entry, binding) = setup();
        let first = "ffffffff-ffff-4fff-bfff-ffffffffffff";
        let second = "00000000-0000-4000-8000-000000000001";
        store
            .conversation_input_capture(100, entry, &binding, first, "Captured first")
            .unwrap();
        let update:crate::telegram::Update=serde_json::from_value(serde_json::json!({"update_id":500,"message":{"message_id":500,"message_thread_id":1,"from":{"id":100,"is_bot":false,"first_name":"Fixture"},"chat":{"id":100,"type":"private"},"text":"Captured between canonical originals"}})).unwrap();
        assert!(store.admit_update(&update).unwrap());
        store
            .conversation_input_capture(
                100,
                entry,
                &binding,
                second,
                "Captured last despite smaller client UUID",
            )
            .unwrap();
        assert!(!store.admit_update(&update).unwrap());
        let first_page = store
            .conversation_telegram_page(100, entry, 0, true)
            .unwrap();
        let captured_at = first_page["items"][0]["received_at"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(chrono::DateTime::parse_from_rfc3339(&captured_at).is_ok());
        assert_eq!(first_page["items"][0]["id"], "telegram:500");
        assert_eq!(
            store
                .conversation_telegram_page(100, entry, 0, true)
                .unwrap()["items"][0]["received_at"],
            captured_at
        );

        assert!(
            !store
                .conversation_input_capture(100, entry, &binding, first, "Captured first")
                .unwrap()
                .1
        );
        {
            let conn = store.conn.lock().unwrap();
            let mut q = conn
                .prepare("SELECT channel,event_id FROM original_ingress_order ORDER BY id")
                .unwrap();
            let order = q
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(
                order,
                vec![
                    ("conversation".into(), first.into()),
                    ("telegram".into(), "500".into()),
                    ("conversation".into(), second.into())
                ]
            );
            conn.execute(
                "DELETE FROM original_ingress_order WHERE channel='telegram'",
                [],
            )
            .unwrap();
        }
        drop(store);
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let conn = store.conn.lock().unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM incoming_updates WHERE update_id=500",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM original_ingress_order WHERE channel='telegram'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }
}
