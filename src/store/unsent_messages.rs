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

/// The phases of an input that is on its way, or that may have been taken: they
/// can still end as not taken.
macro_rules! undecided {
    () => {
        "'retained','queued','sending','steering','uncertain','claude_unconfirmed'"
    };
}

/// The publication `p` is the notice of a message that is not known, now, to be
/// taken or not: it is not sent yet, and not retired either. Nor is the one of
/// an uncertain original of a topic that is on its way again.
pub(super) const NOTICE_WAITS: &str = concat!(
    "((p.kind='turn_failure_notice' AND p.source LIKE 'original:%'
      AND EXISTS(SELECT 1 FROM conversation_inputs c WHERE c.id=substr(p.source,10)
        AND c.phase IN (",
    undecided!(),
    ")))
      OR (p.kind='uncertain_original_notice'
      AND EXISTS(SELECT 1 FROM interaction_instructions i WHERE i.id=p.source
        AND i.phase IN ('queued','retained_unsent','submitting','steering'))))"
);

/// The publication `p` is the one notice of the message `c`: that no turn took
/// it, or that a turn may have (`uncertain_notices`). When the second takes the
/// place of the first, it is the one that is owed.
macro_rules! notice_of {
    () => {
        "p.session_id=c.session_id
         AND ((p.kind='turn_failure_notice' AND p.source='original:'||c.id)
           OR (p.kind='uncertain_original_notice' AND p.source=c.id AND p.phase<>'retired'))"
    };
}
const NOTICE_OF: &str = notice_of!();

/// The person is owed a notice of the message `c` while no turn is known to
/// have taken it, until it is told or they stop it, which is theirs to know
/// about. A notice written and not sent keeps the debt; without one, what ended
/// before the cutoff is history.
pub(super) const DEBT: &str = concat!(
    "(c.phase IN ('claude_rejected','retained_unsent',",
    undecided!(),
    ")
      AND json_type(c.doc,'$.portable')='object'
      AND json_extract(c.doc,'$.paired_actor')=1
      AND json_type(c.doc,'$.tribu_source') IS NOT 'object'
      AND json_type(c.doc,'$.private_matrix') IS NOT 'object'
      AND (json_extract(c.doc,'$.foreground_dialogue') IS NULL
        OR json_type(c.doc,'$.foreground_delegation') IS NOT NULL)
      AND NOT EXISTS(SELECT 1 FROM bot_state b
        WHERE b.key IN ('person_stopped_turn:'||c.local_turn,'stopped_turn:'||c.local_turn))
      AND COALESCE((SELECT max(p.phase IN ('ready','publishing')) FROM topic_publications p
          WHERE ",
    notice_of!(),
    "),
        julianday(COALESCE((SELECT t.completed_at FROM turns t WHERE t.id=c.local_turn),c.created_at))
          >=julianday((SELECT value FROM bot_state
            WHERE key='unsent_message_notice:activated_at'))))"
);

/// Write the notice of every message not taken since the cutoff that has none.
pub(super) fn tell_on(tx: &Connection, human: i64, voice: &NoticeVoice) -> Result<Vec<SessionKey>> {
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
               AND {DEBT}
               AND (t.id IS NULL OR (t.session_id=c.session_id AND t.from_user_id=c.human_id))
               AND NOT EXISTS(SELECT 1 FROM topic_publications p WHERE {NOTICE_OF})
             ORDER BY c.rowid"
        ))?;
        query
            .query_map([human], |r| {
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
        let limited = input.subscription_limit.is_some();
        let cause = if limited {
            Some("quota")
        } else {
            reason.as_deref()
        };
        let body = text(&input.text, cause, limited, voice.spanish);
        let source = format!("original:{id}");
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

/// It quotes the message, because several can wait for the same answer. One
/// refused for the usage limit may still go on by itself or not, and that can
/// change after this is written, prepared or read: it says only what holds in
/// both.
fn text(message: &str, cause: Option<&str>, limited: bool, spanish: bool) -> String {
    let message = message.trim();
    let mut quoted: String = message.chars().take(QUOTE).collect();
    if quoted.len() < message.len() {
        quoted.push('…');
    }
    let why = cause
        .and_then(|cause| super::silence::cause_words(cause, spanish))
        .map(|why| format!(" ({why})"))
        .unwrap_or_default();
    let said = match (limited, spanish) {
        (true, true) => format!(
            "La sesión no tomó este mensaje{why}. Queda guardado. Puede que no se entregue solo. Antes de mandarlo de nuevo fijate si ya tiene respuesta o está en curso."
        ),
        (true, false) => format!(
            "The session did not take this message{why}. It is saved. It may not be delivered by itself. Before you send it again, check whether it already has an answer or is running."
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
