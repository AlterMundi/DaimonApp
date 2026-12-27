//! What the person reads about an original that stays uncertain and is never
//! sent again: its turn was cut, the console ended it with an API error, or a
//! correction of it has no native receipt (#2052).
//!
//! The notice is a row of the topic publication journal, written in the same
//! transaction that settles the original. The journal's insert trigger shows
//! it once in DaimonApp, and its drain owns the Telegram send: a row that was
//! not sent is sent after a restart, a send of unknown outcome is not repeated.
use super::*;
use serde_json::Value;

pub(super) const KIND: &str = "uncertain_original_notice";

/// Rechecked when the row is claimed and again in the transaction that sends:
/// an original settled since then gets no late notice. One on its way again
/// keeps it waiting (`NOTICE_WAITS`), and if that ends in another cut it still
/// holds. So it does for one of the general proven unsent since then.
pub(super) const SCOPE: &str = r#"(p.kind='uncertain_original_notice' AND (
    EXISTS(SELECT 1 FROM interaction_instructions i JOIN interaction_sources x ON x.id=i.input_id
      WHERE i.id=p.source AND x.human_id=p.human_id AND i.phase='uncertain')
    OR EXISTS(SELECT 1 FROM conversation_inputs c WHERE c.id=p.source AND c.human_id=p.human_id
        AND c.local_turn=t.id
        AND c.phase IN ('claude_unconfirmed','claude_rejected','retained_unsent'))))"#;

/// It answers the original where it was written. One that the person wrote to
/// the general in the app goes to Telegram only where the general is shown.
pub(super) const DIRECT: &str = "(p.kind='uncertain_original_notice'
    AND (NOT EXISTS(SELECT 1 FROM conversation_inputs c WHERE c.id=p.source)
      OR EXISTS(SELECT 1 FROM general_telegram_originals o WHERE o.input_id=p.source)))";

/// How Gateway settles a routed turn, beyond the worker's own outcome.
#[derive(Default)]
pub(crate) struct RoutedSettlement<'a> {
    pub spanish: bool,
    /// The topic's name, for the notice of another session's request.
    pub topic: &'a str,
    /// The worker, its unit and its broker are gone: no answer can follow.
    pub writer_gone: bool,
    /// The proof that a cut Claude turn has no writer left, so the next
    /// original resumes its session.
    pub gone_writer: Option<&'a GoneClaudeWriter>,
    /// Corrections a previous Gateway left without a receipt. Those the
    /// outcome does not settle become uncertain with the turn.
    pub unresolved: &'a [String],
}

/// The terminated-writer boundary read from the retained journal.
pub(crate) struct GoneClaudeWriter {
    pub attempt: uuid::Uuid,
    pub native: String,
    pub scope: String,
    pub boundary: &'static str,
}

#[derive(Clone, Copy)]
pub(super) enum Cause<'a> {
    Cut,
    ApiError(Option<&'a str>),
    Correction,
}

impl<'a> Cause<'a> {
    pub(super) fn of_outcome(outcome: &'a Value) -> Option<Self> {
        (outcome["phase"] == "uncertain" && outcome["reason"] == "console_api_error")
            .then(|| Self::ApiError(outcome["apiError"].as_str()))
    }

    fn text(self, spanish: bool) -> &'static str {
        let auth = matches!(self, Self::ApiError(Some(code)) if {
            let code = code.to_ascii_lowercase();
            ["auth", "login"].iter().any(|word| code.contains(word))
        });
        match (self, spanish) {
            (Self::Cut, true) => {
                "Tu mensaje quedó cortado: el proceso que lo atendía se detuvo antes de responder (por ejemplo, porque se reinició la computadora). No lo reenvío solo, para que nada se haga dos veces. Mandalo de nuevo."
            }
            (Self::Cut, false) => {
                "Your message was cut off: the process working on it stopped before it could answer (for example, the computer restarted). I will not send it again by myself, so that nothing is done twice. Please send it again."
            }
            (Self::ApiError(_), true) if auth => {
                "La consola de Claude devolvió un error de acceso a la cuenta y el turno terminó sin respuesta. No reenvío tu mensaje solo, para que nada se haga dos veces. Mandalo de nuevo cuando la cuenta vuelva a estar disponible."
            }
            (Self::ApiError(_), false) if auth => {
                "The Claude console returned an account sign-in error and the turn ended without an answer. I will not send your message again by myself, so that nothing is done twice. Please send it again once the account is available."
            }
            (Self::ApiError(_), true) => {
                "La consola de Claude devolvió un error de API y el turno terminó sin respuesta. No reenvío tu mensaje solo, para que nada se haga dos veces. Mandalo de nuevo."
            }
            (Self::ApiError(_), false) => {
                "The Claude console returned an API error and the turn ended without an answer. I will not send your message again by myself, so that nothing is done twice. Please send it again."
            }
            (Self::Correction, true) => {
                "No pude confirmar que la sesión haya recibido este mensaje. No lo repito, para no mandarlo dos veces. Si no ves una respuesta, mandalo de nuevo:"
            }
            (Self::Correction, false) => {
                "The session may have received this message; acceptance is unconfirmed. I will not repeat it, so that it is not sent twice. If you see no answer, send it again:"
            }
        }
    }

    /// The notice names the message it is about: nothing sends it again.
    fn notice(self, original: &str, corrected: bool, spanish: bool) -> String {
        let limit = if matches!(self, Self::Correction) {
            3000
        } else {
            300
        };
        let mut quoted: String = original.chars().take(limit).collect();
        if quoted.len() < original.len() {
            quoted.push('…');
        }
        let also = match (corrected, spanish) {
            (false, _) => "",
            (true, true) => " Lo que le agregaste mientras trabajaba también quedó sin respuesta.",
            (true, false) => " What you added while it worked was left without an answer too.",
        };
        format!("{}{also}\n\n{quoted}", self.text(spanish))
    }
}

/// A correction the session may not have received, in the human's language.
pub(crate) fn unconfirmed_correction(text: &str, spanish: bool) -> String {
    Cause::Correction.notice(text, false, spanish)
}

/// The same for what another session sent: nobody else would say it may be lost.
pub(crate) fn unconfirmed_request(author: &Value, topic: &str) -> Option<String> {
    let what = match author["kind"].as_str() {
        Some("session_request") => "a request another session sent it",
        Some("session_result") => "the result of a request it made",
        _ => return None,
    };
    Some(format!(
        "#{topic}: the worker may have received {what} (local request {}); acceptance is unconfirmed. It was retained without replay.",
        author["local_request"].as_str().unwrap_or("unknown")
    ))
}

/// Retain the notice of one uncertain routed original where it was written. An
/// original written in DaimonApp has no Telegram message: only the app shows it.
pub(super) fn routed_on(
    conn: &Connection,
    id: &str,
    human: i64,
    local: i64,
    cause: Cause<'_>,
    settlement: &RoutedSettlement<'_>,
) -> Result<()> {
    let input = super::interaction::instruction_on(conn, id, human)?
        .context("Uncertain original missing")?;
    let body = match super::session_requests::author_on(conn, &input.input_id)? {
        Some(author) if author["kind"] != super::late_originals::LATE_AUTHOR => {
            if !matches!(cause, Cause::Correction) {
                return Ok(()); // Its caller is answered through the request.
            }
            unconfirmed_request(&author, settlement.topic)
        }
        _ => {
            // Corrections the session did take ended without an answer too.
            let corrected = !matches!(cause, Cause::Correction)
                && conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM interaction_instructions c
                     WHERE c.session_id=?1 AND c.id<>?2 AND c.phase='accepted'
                       AND json_extract(c.doc,'$.local_turn')=?3
                       AND NOT EXISTS(SELECT 1 FROM interaction_results z WHERE z.local_turn=?3
                         AND z.item_id LIKE 'claude-correction:'||c.id||':%'))",
                    params![input.target_session, id, local],
                    |row| row.get(0),
                )?;
            Some(cause.notice(&input.text, corrected, settlement.spanish))
        }
    };
    let Some(body) = body else {
        return Ok(());
    };
    let retained = conn.execute(
        "INSERT OR IGNORE INTO topic_publications
           (local_turn,session_id,human_id,kind,source,body,phase,instance_id)
         SELECT t.id,coalesce((SELECT o.id FROM sessions o WHERE o.chat_id=?5 AND o.thread_id=?6
             AND o.creator_user_id=x.human_id),i.session_id),x.human_id,?3,i.id,?4,
           CASE WHEN ?7 THEN 'ready' ELSE 'not_selected' END,''
         FROM interaction_instructions i JOIN interaction_sources x ON x.id=i.input_id
         JOIN turns t ON t.id=?2 AND t.session_id=i.session_id
         WHERE i.id=?1 AND i.phase='uncertain' AND json_type(x.doc,'$.tribu_source') IS NOT 'object'",
        params![
            id,
            local,
            KIND,
            body,
            input.origin.chat_id,
            input.origin.thread_id,
            input.origin.message_id.is_some()
        ],
    )?;
    if retained > 0 {
        // This is the original's status: supervision adds no second line.
        conn.execute(
            "INSERT OR IGNORE INTO original_supervision_status(instruction,human_id,kind,at)
             VALUES(?1,?2,?3,?4)",
            params![id, human, KIND, Utc::now().timestamp()],
        )?;
    }
    Ok(())
}

/// The same for an original of the general conversation. A message has one
/// notice, and a notice never changes what it says: refused before and told so,
/// or perhaps told, it gets no other; if nobody had reserved that notice to
/// send it, it is retired and this one takes its place.
pub(super) fn general_on(
    conn: &Connection,
    input: &ConversationInput,
    local: i64,
    cause: Cause<'_>,
    spanish: bool,
) -> Result<()> {
    if input.tribu_source.is_some() || input.private_matrix.is_some() {
        return Ok(());
    }
    let refused: Option<(i64, bool)> = conn
        .query_row(
            "SELECT p.id,p.phase NOT IN ('ready','publishing')
               OR EXISTS(SELECT 1 FROM topic_publication_parts x
                 WHERE x.publication=p.id AND x.phase<>'ready')
             FROM topic_publications p WHERE p.kind='turn_failure_notice'
               AND p.source='original:'||?1 AND p.session_id=?2 AND p.phase<>'retired'",
            params![input.id, input.session],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((publication, told)) = refused {
        if told {
            return Ok(());
        }
        // Whoever holds that row can no longer send it.
        conn.execute(
            "UPDATE topic_publications SET phase='retired' WHERE id=?1",
            [publication],
        )?;
    }
    conn.execute(
        "INSERT OR IGNORE INTO topic_publications
           (local_turn,session_id,human_id,kind,source,body,phase,instance_id)
         VALUES(?1,?2,?3,?4,?5,?6,'ready','')",
        params![
            local,
            input.session,
            input.human,
            KIND,
            input.id,
            cause.notice(&input.text, false, spanish)
        ],
    )?;
    Ok(())
}

impl Store {
    /// The notice of a cut, as the settlement writes it.
    #[cfg(test)]
    pub(crate) fn test_cut_notice(&self, id: &str, human: i64, local: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        routed_on(&conn, id, human, local, Cause::Cut, &Default::default())
    }

    /// The original is uncertain and has its durable notice, of this turn or of
    /// one before it.
    pub(crate) fn uncertain_notice_retained(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM topic_publications p
             JOIN interaction_instructions i ON i.id=p.source AND i.phase='uncertain'
             WHERE p.kind=?1 AND p.source=?2 AND p.phase<>'retired')",
            params![KIND, id],
            |row| row.get(0),
        )?)
    }
}
