//! Per-topic silence supervision and failure-storm circuit (P0 of the
//! 2026-12-07 stability plan). Durable facts only: a failure streak per topic,
//! at most one open incident per topic, and which human originals already
//! received a visible status. The circuit never discards, replays or
//! cancels an input: it only withholds new automatic rounds while open.
use super::*;

fn settled_on(conn: &Connection, instruction: &str, human: i64) -> Result<Option<(String, i64)>> {
    Ok(conn
        .query_row(
            "SELECT reason,at FROM original_silence_settled WHERE instruction=?1 AND human_id=?2",
            params![instruction, human],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// A failure cause in plain words for the human, or None when the cause is
/// not known well enough to name. Internal codes are never shown.
pub(crate) fn cause_words(cause: &str, spanish: bool) -> Option<&'static str> {
    let cause = cause.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| cause.contains(w));
    let (es, en) = if has(&["permission_waiting", "dialog_waiting", "quota_menu"]) {
        (
            "la consola de Claude quedó esperando una confirmación",
            "the Claude console was waiting for a confirmation",
        )
    } else if has(&["_after_quota"]) {
        (
            "la sesión siguió trabajando por su cuenta después del límite de uso",
            "the session went on working by itself after the usage limit",
        )
    } else if has(&[
        "quota",
        "usage limit",
        "usage_limit",
        "rate_limit",
        "rate limit",
        "exhaust",
    ]) {
        (
            "se agotó el límite de uso de la cuenta",
            "the account's usage limit was reached",
        )
    } else if has(&["writer_busy", "workspace_busy"]) {
        (
            "la consola estaba ocupada con otro trabajo",
            "the console was busy with other work",
        )
    } else if has(&[
        "session_unavailable",
        "resume_session_missing",
        "session_missing",
    ]) {
        (
            "la sesión no estaba disponible",
            "the session was unavailable",
        )
    } else if has(&[
        "unauthorized",
        "credential",
        "login",
        "auth_",
        "authentication",
        "token_expired",
    ]) {
        (
            "falló el acceso a la cuenta",
            "the account could not sign in",
        )
    } else if has(&["console_api_error"]) {
        (
            "la consola de Claude devolvió un error de API",
            "the Claude console returned an API error",
        )
    } else if has(&["console_exited"]) {
        (
            "la consola de Claude se cerró mientras trabajaba",
            "the Claude console closed while it was working",
        )
    } else if has(&["start_failed"]) {
        (
            "la consola de Claude no pudo arrancar",
            "the Claude console could not start",
        )
    } else {
        return None;
    };
    Some(if spanish { es } else { en })
}

impl Store {
    pub(super) fn init_silence_supervision(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS turn_failure_streaks(
                    chat_id INTEGER NOT NULL,thread_id INTEGER NOT NULL,cause TEXT NOT NULL,
                    times TEXT NOT NULL,last_attempt TEXT,PRIMARY KEY(chat_id,thread_id));
                 CREATE TABLE IF NOT EXISTS turn_circuit_incidents(
                    id TEXT PRIMARY KEY,chat_id INTEGER NOT NULL,thread_id INTEGER NOT NULL,
                    producer TEXT NOT NULL,cause TEXT NOT NULL,opened_at INTEGER NOT NULL,
                    last_failure_at INTEGER NOT NULL,failures INTEGER NOT NULL,
                    announced_at INTEGER,resolved_at INTEGER,resolution TEXT,last_attempt TEXT);
                 CREATE UNIQUE INDEX IF NOT EXISTS turn_circuit_one_open
                    ON turn_circuit_incidents(chat_id,thread_id) WHERE resolved_at IS NULL;
                 CREATE TABLE IF NOT EXISTS original_supervision_status(
                    instruction TEXT PRIMARY KEY,human_id INTEGER NOT NULL,kind TEXT NOT NULL,
                    at INTEGER NOT NULL);
                 CREATE TABLE IF NOT EXISTS original_silence_settled(
                    instruction TEXT PRIMARY KEY,human_id INTEGER NOT NULL,reason TEXT NOT NULL,
                    at INTEGER NOT NULL);
                 CREATE TABLE IF NOT EXISTS original_status_lines(
                    chat_id INTEGER NOT NULL,origin_message INTEGER NOT NULL,
                    status_message INTEGER NOT NULL,at INTEGER NOT NULL,
                    PRIMARY KEY(chat_id,origin_message));",
            )?;
        Ok(())
    }

    /// Why the owner settled one original without a status, and when.
    pub(crate) fn silent_settled(
        &self,
        human: i64,
        instruction: &str,
    ) -> Result<Option<(String, i64)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        settled_on(&conn, instruction, human)
    }

    pub(crate) fn original_status(&self, instruction: &str) -> Result<Option<(String, i64)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                "SELECT kind,at FROM original_supervision_status WHERE instruction=?1",
                [instruction],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn causes_are_named_only_when_known_and_never_as_codes() {
        // A console waiting on a dialog is not an access problem (#Refactor, 2026-12-08).
        assert_eq!(
            cause_words("not_submitted console_permission_waiting", true),
            Some("la consola de Claude quedó esperando una confirmación")
        );
        assert_eq!(
            cause_words("failed You've hit your usage limit", true),
            Some("se agotó el límite de uso de la cuenta")
        );
        assert_eq!(
            cause_words("topic_native_session_unavailable", true),
            Some("la sesión no estaba disponible")
        );
        assert_eq!(
            cause_words("not_submitted console_unit_start_failed", false),
            Some("the Claude console could not start")
        );
        assert_eq!(cause_words("unclassified", true), None);
        assert_eq!(cause_words("routed worker outcome unavailable", true), None);
        assert_eq!(cause_words("permission denied", true), None);
    }
}
