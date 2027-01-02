//! Original committed entry inputs, not model-authored messages or new authority.
use super::*;
use anyhow::bail;

pub(super) fn entry_inputs_on(
    conn: &Connection,
    key: SessionKey,
    human: i64,
    native: &str,
    selected: Option<i64>,
) -> Result<Vec<crate::telegram::Update>> {
    entry_inputs_query(conn, key, human, native, selected, false, None, &[])
}

// Only relay chronology can name the exact local writer still preparing its
// first native input. Original-selection callers always require a native binding.
#[allow(clippy::too_many_arguments)]
fn entry_inputs_query(
    conn: &Connection,
    key: SessionKey,
    human: i64,
    native: &str,
    selected: Option<i64>,
    committed: bool,
    preparing_local: Option<i64>,
    carried: &[String],
) -> Result<Vec<crate::telegram::Update>> {
    let mut query=conn.prepare("SELECT i.payload_json FROM incoming_updates i JOIN turns t ON t.id=i.turn_id JOIN sessions s ON s.id=t.session_id JOIN users u ON u.tg_user_id=s.creator_user_id JOIN bot_state captured ON captured.key='stop_input_epoch:'||i.update_id LEFT JOIN bot_state current ON current.key='stop_admission_epoch:'||s.creator_user_id WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1 AND t.from_user_id=?3 AND s.codex_thread_id=?4 AND (t.native_thread_id=?4 OR (t.id=?7 AND t.native_thread_id IS NULL AND t.status='running')) AND (i.status IN ('started','settled','steering') OR (i.status='undetermined' AND EXISTS(
        SELECT 1 FROM native_input_receipts n WHERE n.update_id=i.update_id
        AND n.native_thread=?4 AND n.native_turn!=''))
        OR (?6=1 AND i.status='undetermined' AND EXISTS(SELECT 1 FROM interaction_creations c WHERE c.human_id=?3 AND c.entry_chat=?1 AND c.entry_topic=?2 AND c.input_update=i.update_id))) AND json_extract(i.payload_json,'$.message.from.id')=?3 AND json_extract(i.payload_json,'$.message.chat.id')=?1 AND json_extract(i.payload_json,'$.message.message_thread_id')=?2 AND (json_type(i.payload_json,'$.message.text')='text' OR EXISTS(SELECT 1 FROM interaction_voice_inputs v WHERE v.update_id=i.update_id AND v.human_id=?3 AND v.phase='committed')) AND (captured.value=COALESCE(current.value,'initial') OR captured.value IN (SELECT value FROM json_each(?8))) AND (?5 IS NULL OR i.update_id=?5) ORDER BY i.update_id DESC LIMIT 12")?;
    let rows = query.query_map(
        params![
            key.chat_id,
            key.thread_id,
            human,
            native,
            selected,
            committed,
            preparing_local,
            serde_json::to_string(carried)?
        ],
        |r| r.get::<_, String>(0),
    )?;
    rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
}

use crate::interaction::{InputReference, ReturnRoute, SourceInput};

impl rusqlite::ToSql for InputReference {
    fn to_sql(&self, a: rusqlite::types::Assign) -> rusqlite::Result<()> {
        match self {
            Self::Telegram(id) => id.to_sql(a),
            Self::Conversation(id) => id.to_sql(a),
        }
    }
}

pub(super) fn original_on(
    conn: &Connection,
    key: SessionKey,
    human: i64,
    native: &str,
    reference: &InputReference,
    channel: &str,
    committed: bool,
) -> Result<(SourceInput, Option<crate::telegram::Message>)> {
    reference.validate()?;
    let source_channel = if reference.update().is_some() {
        channel
    } else {
        "conversation"
    };
    super::matrix::unclaimed_on(
        conn,
        human,
        source_channel,
        &reference.event(),
        reference.update(),
    )?;
    original_owned_on(conn, key, human, native, reference, channel, committed)
}

// An already selected workflow revalidates the same retained original without
// treating its own immutable selection as a competing admission.
pub(super) fn original_owned_on(
    conn: &Connection,
    key: SessionKey,
    human: i64,
    native: &str,
    reference: &InputReference,
    channel: &str,
    committed: bool,
) -> Result<(SourceInput, Option<crate::telegram::Message>)> {
    original_owned_carried_on(conn, key, human, native, reference, channel, committed, &[])
}

/// As `original_owned_on`, also accepting an original admitted in one of the
/// exact `carried` admission epochs. Only a selection that already pinned
/// this original and was carried across a released Stop by its own guarded
/// re-arm may pass them; every other caller passes none. Binding, native
/// thread, fence and writer hold are still checked against the current entry.
#[allow(clippy::too_many_arguments)]
pub(super) fn original_owned_carried_on(
    conn: &Connection,
    key: SessionKey,
    human: i64,
    native: &str,
    reference: &InputReference,
    channel: &str,
    committed: bool,
    carried: &[String],
) -> Result<(SourceInput, Option<crate::telegram::Message>)> {
    reference.validate()?;
    match reference {
        InputReference::Telegram(update) => {
            if channel == "telegram:0" {
                bail!("Original Telegram provenance unavailable without a retained bot identity");
            }
            let original = entry_inputs_query(
                conn,
                key,
                human,
                native,
                Some(*update),
                committed,
                None,
                carried,
            )?
            .pop()
            .context("Original Telegram input unavailable")?;
            telegram_source(conn, original, human, channel)
        }
        InputReference::Conversation(id) => {
            let input = super::conversation_inputs::read_on(conn, id, human)?;
            super::conversation_inputs::eligible_carried_on(conn, &input, carried)?;
            // A portable (Claude) original runs in its own native session; its
            // entry binding identity is still the retained input.native.
            let linked:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM turns WHERE id=?1 AND session_id=?2 AND from_user_id=?3
                AND (native_thread_id=?4 OR (?5 AND execution_harness<>'codex' AND native_thread_id IS NOT NULL)))",
                params![input.local_turn,input.session,human,native,input.portable.is_some()],|r|r.get(0))?;
            let routed=input.phase=="routed" && input.routing.as_ref().and_then(|r|r.instruction.as_ref()).is_some_and(|id|conn.query_row("SELECT EXISTS(SELECT 1 FROM interaction_instructions i JOIN interaction_sources x ON x.id=i.input_id WHERE i.id=?1 AND x.channel='conversation' AND x.event_id=?2 AND x.human_id=?3)",params![id,input.id,human],|r|r.get::<_,bool>(0)).unwrap_or(false));
            let retained_creation=committed && input.phase=="uncertain" && conn.query_row("SELECT EXISTS(SELECT 1 FROM interaction_creations WHERE human_id=?1 AND entry_chat=?2 AND entry_topic=?3 AND input_update=?4)",params![human,key.chat_id,key.thread_id,id],|r|r.get::<_,bool>(0))?;
            if input.entry != key
                || input.native != native
                || !(linked || routed)
                || !(routed
                    || matches!(input.phase.as_str(), "sending" | "steering" | "accepted")
                    || retained_creation)
            {
                bail!("Original conversation input is not linked to this native entry");
            }
            Ok((conversation_source(&input), None))
        }
    }
}

fn telegram_source(
    conn: &Connection,
    original: crate::telegram::Update,
    human: i64,
    channel: &str,
) -> Result<(SourceInput, Option<crate::telegram::Message>)> {
    let update = original.update_id;
    let (text, transcription) = super::voice::content_on(conn, &original, human)?;
    let message = original.message.context("Original message missing")?;
    let origin = ReturnRoute {
        chat_id: message.chat.id,
        thread_id: message.message_thread_id.unwrap_or(0),
        message_id: Some(message.message_id),
    };
    Ok((
        SourceInput {
            telegram_files: vec![],
            telegram_album_members: Vec::new(),
            tribu_source: None,
            transcription,
            channel: channel.into(),
            event_id: update.to_string(),
            update_id: Some(update),
            human_id: human,
            target_sessions: vec![],
            origin,
            text,
        },
        Some(message),
    ))
}

/// What the person wrote in the entry's own topic and the Gateway gave to the
/// new core that serves it: no turn of a session of the Gateway has it.
pub(super) fn journaled_original_on(
    conn: &Connection,
    key: SessionKey,
    human: i64,
    update: i64,
    channel: &str,
    carried: &[String],
) -> Result<Option<SourceInput>> {
    let original: Option<String> = conn
        .query_row(
            "SELECT i.payload_json FROM incoming_updates i
             JOIN users u ON u.tg_user_id=?3 AND u.allowed=1
             JOIN bot_state captured ON captured.key='stop_input_epoch:'||i.update_id
             LEFT JOIN bot_state current ON current.key='stop_admission_epoch:'||?3
             WHERE i.update_id=?4 AND i.status='journaled' AND i.turn_id IS NULL
               AND json_extract(i.payload_json,'$.message.from.id')=?3
               AND json_extract(i.payload_json,'$.message.chat.id')=?1
               AND json_extract(i.payload_json,'$.message.message_thread_id')=?2
               AND json_type(i.payload_json,'$.message.text')='text'
               AND (captured.value=COALESCE(current.value,'initial')
                    OR captured.value IN (SELECT value FROM json_each(?5)))",
            params![
                key.chat_id,
                key.thread_id,
                human,
                update,
                serde_json::to_string(carried)?
            ],
            |r| r.get(0),
        )
        .optional()?;
    let Some(original) = original else {
        return Ok(None);
    };
    let original = serde_json::from_str(&original)?;
    Ok(Some(telegram_source(conn, original, human, channel)?.0))
}

pub(super) fn source_reference(source: &SourceInput) -> Option<InputReference> {
    source.update_id.map(InputReference::Telegram).or_else(|| {
        (source.channel == "conversation")
            .then(|| InputReference::Conversation(source.event_id.clone()))
    })
}
pub(super) fn original_order_on(conn: &Connection, source: &SourceInput) -> Result<Option<i64>> {
    let Some(reference) = source_reference(source) else {
        return Ok(None);
    };
    let channel = if reference.update().is_some() {
        "telegram"
    } else {
        "conversation"
    };
    Ok(conn
        .query_row(
            "SELECT id FROM original_ingress_order WHERE channel=?1 AND event_id=?2",
            params![channel, reference.event()],
            |r| r.get(0),
        )
        .optional()?)
}

pub(super) fn conversation_source(input: &super::ConversationInput) -> SourceInput {
    SourceInput {
        telegram_files: vec![],
        telegram_album_members: Vec::new(),
        tribu_source: input.tribu_source.clone(),
        transcription: input
            .voice
            .as_ref()
            .and_then(|voice| voice.transcription.clone()),
        channel: "conversation".into(),
        event_id: input.id.clone(),
        update_id: None,
        human_id: input.human,
        target_sessions: vec![],
        origin: ReturnRoute {
            chat_id: input.entry.chat_id,
            thread_id: input.entry.thread_id,
            message_id: None,
        },
        text: input.text.clone(),
    }
}

pub(super) fn dispatched_source_on(
    conn: &Connection,
    id: &str,
    human: i64,
    writer: &str,
) -> Result<bool> {
    let source = super::routing::source_on(conn, id, human)?;
    if source.channel != "conversation" {
        return Ok(true);
    }
    let input = super::conversation_inputs::read_on(conn, &source.event_id, human)?;
    Ok(super::conversation_inputs::eligible_dispatched_source_on(conn, &input, writer).is_ok())
}

impl Store {
    /// The files and the selected pictures of an app original as it was
    /// captured, whether this store still holds their bytes or not.
    pub(crate) fn interaction_captured_media(
        &self,
        id: &str,
        human: i64,
    ) -> Result<(
        Vec<crate::files::FileReference>,
        Option<crate::visual::VisualSelection>,
    )> {
        let source = self.interaction_source(id, human)?;
        let conn = self.conn.lock().expect("store mutex poisoned");
        let input = super::conversation_inputs::read_on(&conn, &source.event_id, human)?;
        Ok((input.files, input.visual))
    }

    /// The client surface of a routed human original (Telegram, DaimonApp
    /// web, Holodeck or voice); none for session- or Gateway-authored inputs.
    pub fn interaction_client_surface(
        &self,
        id: &str,
        human: i64,
    ) -> Result<Option<crate::client_surface::ClientSurface>> {
        let source = self.interaction_source(id, human)?;
        if source.tribu_source.is_some() {
            return Ok(None);
        }
        if source.channel != "conversation" {
            return Ok(crate::client_surface::ClientSurface::of_original(
                &source.channel,
                None,
                false,
            ));
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(
            super::conversation_inputs::read_on(&conn, &source.event_id, human)
                .ok()
                .and_then(|original| original.client_surface()),
        )
    }
}
