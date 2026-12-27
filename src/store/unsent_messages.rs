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

/// Write the notice of every message not taken since the cutoff that has none.
pub(super) fn tell_on(
    tx: &Connection,
    human: i64,
    now: i64,
    voice: &NoticeVoice,
) -> Result<Vec<SessionKey>> {
    // A message that a Stop of the person ended is theirs to know about. One
    // refused with no turn of its own hangs from the last turn of its session.
    let found: Vec<(String, i64, i64, Option<String>)> = {
        let mut query = tx.prepare(&format!(
            "SELECT c.id,c.session_id,a.id,r.reason FROM conversation_inputs c
             JOIN sessions s ON s.id=c.session_id AND s.creator_user_id=c.human_id
             JOIN users u ON u.tg_user_id=c.human_id AND u.allowed=1
             LEFT JOIN turns t ON t.id=c.local_turn
             LEFT JOIN turn_failure_reasons r ON r.turn_id=t.id
             JOIN turns a ON a.id=COALESCE(t.id,
               (SELECT MAX(l.id) FROM turns l WHERE l.session_id=c.session_id AND l.from_user_id=c.human_id))
             WHERE c.human_id=?1 AND c.phase IN {NOT_TAKEN}
               AND julianday(COALESCE(t.completed_at,c.created_at))
                   >=julianday((SELECT value FROM bot_state WHERE key=?2))
               AND a.session_id=c.session_id AND a.from_user_id=c.human_id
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
                   AND p.session_id=c.session_id)
             ORDER BY c.rowid"
        ))?;
        query
            .query_map(params![human, CUTOFF_KEY], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?
    };
    let mut told = Vec::new();
    for (id, session, anchor, reason) in found {
        let input = super::conversation_inputs::read_on(tx, &id, human)?;
        if crate::client_surface::ClientSurface::is_deploy_canary(input.client) {
            continue;
        }
        let limit = input.subscription_limit.as_ref();
        // What `due_general_claude_quota` takes up again by itself.
        let resets = limit
            .filter(|limit| matches!(limit.window.as_deref(), Some("five_hour" | "seven_day")))
            .and_then(|limit| limit.resets_at)
            .filter(|_| voice.general_quota_resumes && input.phase == "claude_rejected");
        let continues = match resets {
            Some(resets) => tx
                .query_row(
                    "SELECT 1 FROM conversation_inputs c WHERE c.id=?1
                       AND json_type(c.doc,'$.quota_continuation') IS NULL
                       AND NOT EXISTS(SELECT 1 FROM conversation_inputs later
                         WHERE later.session_id=c.session_id AND later.rowid>c.rowid
                           AND json_type(later.doc,'$.portable')='object')",
                    [&id],
                    |_| Ok(()),
                )
                .optional()?
                .map(|()| resets),
            None => None,
        };
        let cause = if limit.is_some() {
            Some("quota")
        } else {
            reason.as_deref()
        };
        let body = text(&input.text, cause, continues, now, voice.spanish);
        if tx.execute(
            "INSERT OR IGNORE INTO topic_publications
               (local_turn,session_id,human_id,kind,source,body,phase,instance_id)
             VALUES(?1,?2,?3,'turn_failure_notice','original:'||?4,?5,'ready','')",
            params![anchor, session, human, id, body],
        )? > 0
        {
            told.push(session_key(tx, session)?);
        }
    }
    Ok(told)
}

/// It quotes the message, because several can wait for the same answer.
fn text(
    message: &str,
    cause: Option<&str>,
    continues: Option<i64>,
    now: i64,
    spanish: bool,
) -> String {
    let message = message.trim();
    let mut quoted: String = message.chars().take(QUOTE).collect();
    if quoted.len() < message.len() {
        quoted.push('…');
    }
    let why = cause
        .and_then(|cause| super::silence::cause_words(cause, spanish))
        .map(|why| format!(" ({why})"))
        .unwrap_or_default();
    let said = match (continues, spanish) {
        (Some(resets), _) => {
            let at = chrono::DateTime::from_timestamp(resets.max(now) + 3600, 0)
                .map(crate::limits::people_time)
                .map(|at| at.format("%d/%m %H:%M").to_string())
                .unwrap_or_default();
            if spanish {
                format!(
                    "La sesión todavía no tomó este mensaje{why}. Queda en espera y se retoma solo cuando haya cupo. Si el {at} (hora de Argentina) no hay respuesta, o si escribís otro antes, mandalo de nuevo."
                )
            } else {
                format!(
                    "The session has not taken this message yet{why}. It waits and goes on by itself once there is quota. If there is no answer by {at} (Argentina time), or if you write another one first, send it again."
                )
            }
        }
        (None, true) => format!(
            "La sesión no tomó este mensaje{why} y no se entrega solo. Hace falta que lo mandes de nuevo."
        ),
        (None, false) => format!(
            "The session did not take this message{why} and it is not delivered by itself. Please send it again."
        ),
    };
    if quoted.is_empty() {
        said
    } else {
        format!("{said}\n\n«{quoted}»")
    }
}
