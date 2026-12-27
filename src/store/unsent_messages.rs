//! A person's message to a Claude-served general conversation that its session
//! did not take. The failure guard tells an episode once; this tells each
//! message once, in the same thread, so that none is lost in silence. It only
//! observes settled inputs: it starts, retries or replays nothing, and the
//! notice itself is the record that it was written.
//!
//! A message of a rooted topic is not here: known unsent, it is delivered again
//! by itself, and the silence supervisor gives it its own line.
use super::turn_failure_guard::{NoticeVoice, session_key};
use super::*;

/// The phases of an input that no turn took and that nothing sends again by
/// itself, but for a quota refusal that may still go on once. The scope of the
/// publication reads the same ones when the notice is sent.
const NOT_TAKEN: &str = "('claude_rejected','retained_unsent')";
/// Messages settled before this Gateway first looked are history.
const CUTOFF_KEY: &str = "unsent_message_notice:activated_at";
const QUOTE: usize = 300;

pub(super) fn cutoff_on(conn: &Connection) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO bot_state(key,value) VALUES(?1,?2)",
        params![CUTOFF_KEY, now_string()],
    )?;
    Ok(())
}

/// Write the notice of every message not taken since the cutoff that has none,
/// and correct one that is not sent yet when what it says no longer holds.
pub(super) fn tell_on(
    tx: &Connection,
    human: i64,
    now: i64,
    voice: &NoticeVoice,
    writer: &str,
) -> Result<Vec<SessionKey>> {
    // A message that a Stop of the person ended is theirs to know about.
    type Found = (String, i64, Option<i64>, Option<String>, bool);
    let found: Vec<Found> = {
        let mut query = tx.prepare(&format!(
            "SELECT c.id,c.session_id,t.id,r.reason,
               EXISTS(SELECT 1 FROM general_telegram_originals o WHERE o.input_id=c.id)
             FROM conversation_inputs c
             JOIN sessions s ON s.id=c.session_id AND s.creator_user_id=c.human_id
             JOIN users u ON u.tg_user_id=c.human_id AND u.allowed=1
             LEFT JOIN turns t ON t.id=c.local_turn
             LEFT JOIN turn_failure_reasons r ON r.turn_id=t.id
             WHERE c.human_id=?1 AND c.phase IN {NOT_TAKEN}
               AND julianday(COALESCE(t.completed_at,c.created_at))
                   >=julianday((SELECT value FROM bot_state WHERE key=?2))
               AND (t.id IS NULL OR (t.session_id=c.session_id AND t.from_user_id=c.human_id))
               AND json_type(c.doc,'$.portable')='object'
               AND json_extract(c.doc,'$.paired_actor')=1
               AND json_type(c.doc,'$.tribu_source') IS NOT 'object'
               AND json_type(c.doc,'$.private_matrix') IS NOT 'object'
               AND (json_extract(c.doc,'$.foreground_dialogue') IS NULL
                 OR json_type(c.doc,'$.foreground_delegation') IS NOT NULL)
               AND NOT EXISTS(SELECT 1 FROM bot_state b
                 WHERE b.key IN ('person_stopped_turn:'||t.id,'stopped_turn:'||t.id))
               AND NOT EXISTS(SELECT 1 FROM topic_publications p
                 WHERE p.kind='turn_failure_notice' AND p.source='original:'||c.id
                   AND p.session_id=c.session_id AND p.phase<>'ready')
             ORDER BY c.rowid"
        ))?;
        query
            .query_map(params![human, CUTOFF_KEY], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<rusqlite::Result<_>>()?
    };
    let mut told = Vec::new();
    for (id, session, turn, reason, from_telegram) in found {
        let input = super::conversation_inputs::read_on(tx, &id, human)?;
        if crate::client_surface::ClientSurface::is_deploy_canary(input.client) {
            continue;
        }
        let waits = voice.general_quota_resumes
            && super::conversation_inputs::quota_continuation_open_on(tx, &id, writer, now)?;
        let cause = if input.subscription_limit.is_some() {
            Some("quota")
        } else {
            reason.as_deref()
        };
        let body = text(&input.text, cause, waits, voice.spanish);
        let source = format!("original:{id}");
        let waiting: Option<String> = tx
            .query_row(
                "SELECT body FROM topic_publications
                 WHERE kind='turn_failure_notice' AND source=?1 AND session_id=?2",
                params![source, session],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(waiting) = waiting {
            if waiting != body {
                tx.execute(
                    "UPDATE topic_publications SET body=?3
                     WHERE kind='turn_failure_notice' AND source=?1 AND session_id=?2 AND phase='ready'",
                    params![source, session, body],
                )?;
            }
            continue;
        }
        let turn = match turn {
            Some(turn) => turn,
            None => never_begun_on(tx, &input)?,
        };
        // What the person wrote in the app goes to Telegram only where the
        // conversation is shown there. Otherwise the notice stays readable in
        // the app, and turning the projection on later does not send it.
        let phase = if from_telegram || voice.general_projected {
            "ready"
        } else {
            "not_selected"
        };
        tx.execute(
            "INSERT INTO topic_publications
               (local_turn,session_id,human_id,kind,source,body,phase,instance_id)
             VALUES(?1,?2,?3,'turn_failure_notice',?4,?5,?6,'')",
            params![turn, session, human, source, body, phase],
        )?;
        if phase == "ready" {
            told.push(session_key(tx, session)?);
        }
    }
    Ok(told)
}

/// The record of a message whose turn never began, for its notice to hang from:
/// its own, so that no other turn lends it its scope. It neither failed nor
/// answered, names no native session and starts nothing.
fn never_begun_on(tx: &Connection, input: &ConversationInput) -> Result<i64> {
    let now = now_string();
    tx.execute(
        "INSERT INTO turns(session_id,from_user_id,prompt,status,started_at,completed_at,
           execution_harness,execution_generation)
         VALUES(?1,?2,?3,'cancelled',?4,?4,?5,
           (SELECT generation FROM conversation_entry_generations WHERE session_id=?1))",
        params![
            input.session,
            input.human,
            input.portable_prompt(),
            now,
            input.portable.as_ref().map(|target| target.harness.name())
        ],
    )?;
    Ok(tx.last_insert_rowid())
}

/// It quotes the message, because several can wait for the same answer. One that
/// Gateway may take up again is never said to need another: it can be running
/// when this is read.
fn text(message: &str, cause: Option<&str>, waits: bool, spanish: bool) -> String {
    let message = message.trim();
    let mut quoted: String = message.chars().take(QUOTE).collect();
    if quoted.len() < message.len() {
        quoted.push('…');
    }
    let why = cause
        .and_then(|cause| super::silence::cause_words(cause, spanish))
        .map(|why| format!(" ({why})"))
        .unwrap_or_default();
    let said = match (waits, spanish) {
        (true, true) => format!(
            "La sesión todavía no tomó este mensaje{why}. Queda guardado y puede retomarse solo cuando haya cupo, aunque no es seguro. Antes de mandarlo de nuevo fijate en qué quedó este mensaje: puede estar en curso."
        ),
        (true, false) => format!(
            "The session has not taken this message yet{why}. It is saved and may go on by itself once there is quota, though that is not certain. Before you send it again, check what became of this message: it may be running."
        ),
        (false, true) => format!(
            "La sesión no tomó este mensaje{why} y no se entrega solo. Hace falta que lo mandes de nuevo."
        ),
        (false, false) => format!(
            "The session did not take this message{why} and it is not delivered by itself. Please send it again."
        ),
    };
    if quoted.is_empty() {
        said
    } else {
        format!("{said}\n\n«{quoted}»")
    }
}
