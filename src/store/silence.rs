//! Per-topic silence supervision and failure-storm circuit (P0 of the
//! 2026-12-07 stability plan). Durable facts only: a failure streak per topic,
//! at most one open incident per topic, and which human originals already
//! received a visible status. The circuit never discards, replays or
//! cancels an input: it only withholds new automatic rounds while open.
use super::*;
use serde_json::{Value, json};

/// Human ingress channels. Every other channel is an automatic producer.
pub(crate) fn human_channel(channel: &str) -> bool {
    channel == "conversation" || channel == "telegram" || channel.starts_with("telegram:")
}

/// The instruction `i` was not taken, nobody was told of it and the owner did
/// not settle it.
const UNTOLD: &str = "COALESCE(json_extract(i.doc,'$.native_input_accepted'),0)=0
    AND NOT EXISTS(SELECT 1 FROM original_supervision_status x WHERE x.instruction=i.id)
    AND NOT EXISTS(SELECT 1 FROM original_silence_settled x WHERE x.instruction=i.id)";

/// No crossing to the new core has it: one that has tells the person of it.
const NOT_CROSSING: &str = "json_type(i.doc,'$.moved') IS NULL";

/// The instruction `i` of the source `s` that the owner may settle: a
/// person's, that ended without being taken and without a status.
fn settleable() -> String {
    format!(
        "{HUMAN_CHANNEL} AND i.phase IN ('retained_unsent','uncertain','rejected') AND {UNTOLD}"
    )
}

fn settled_on(conn: &Connection, instruction: &str, human: i64) -> Result<Option<(String, i64)>> {
    Ok(conn
        .query_row(
            "SELECT reason,at FROM original_silence_settled WHERE instruction=?1 AND human_id=?2",
            params![instruction, human],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// [`human_channel`] of the source `s`, for a query with a limit: one that
/// filters its rows afterwards sees no person behind enough other rows.
const HUMAN_CHANNEL: &str =
    "(s.channel IN ('conversation','telegram') OR substr(s.channel,1,9)='telegram:')";

/// A failure cause comparable across attempts: identifiers, numbers and
/// whitespace never make two otherwise equal failures distinct.
pub(crate) fn normalize_cause(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(160));
    let mut token = String::new();
    let flush = |token: &mut String, out: &mut String| {
        if token.is_empty() {
            return;
        }
        let digits = token.chars().filter(|c| c.is_ascii_digit()).count();
        let hex = token.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
        if digits > 0 && (hex || digits * 2 >= token.len()) {
            out.push('#');
        } else {
            out.push_str(&token.to_lowercase());
        }
        token.clear();
    };
    for c in raw.chars() {
        if c.is_alphanumeric() || c == '_' || c == '-' {
            token.push(c);
        } else {
            flush(&mut token, &mut out);
            if c.is_whitespace() {
                if !out.ends_with(' ') && !out.is_empty() {
                    out.push(' ');
                }
            } else {
                out.push(c);
            }
        }
        if out.len() >= 160 {
            break;
        }
    }
    flush(&mut token, &mut out);
    let trimmed = out.trim();
    let mut end = trimmed.len().min(160);
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    if trimmed.is_empty() {
        "unspecified".to_owned()
    } else {
        trimmed[..end].to_owned()
    }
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

/// An open circuit is half open once this long has passed since its last
/// failure: automatic rounds may probe it again, so retained work resumes by
/// itself when the cause clears instead of waiting for the next human
/// message. A failed probe counts on the same incident and restarts the wait,
/// which doubles with each failure after the opening streak up to
/// `CIRCUIT_PROBE_MAX_SECONDS`. The circuit is never abandoned, and human
/// ingress is never withheld.
pub(crate) const CIRCUIT_PROBE_AFTER_SECONDS: i64 = 120;
/// The longest wait between automatic probes of a circuit that keeps failing.
pub(crate) const CIRCUIT_PROBE_MAX_SECONDS: i64 = 3600;
/// Failures at the default opening streak; later failures are failed probes.
const CIRCUIT_OPENING_FAILURES: i64 = 3;

/// The quiet time an open circuit with this many failures needs before the
/// next automatic probe: 120 s, doubling per failed probe, at most an hour.
pub(crate) fn circuit_probe_after(failures: i64) -> i64 {
    let exponent = failures
        .saturating_sub(CIRCUIT_OPENING_FAILURES)
        .clamp(0, 16) as u32;
    CIRCUIT_PROBE_AFTER_SECONDS
        .saturating_mul(1_i64 << exponent)
        .min(CIRCUIT_PROBE_MAX_SECONDS)
}

/// The same wait as `circuit_probe_after`, over a turn_circuit_incidents row
/// aliased as `c`, for SQL selections of automatic work.
pub(crate) const CIRCUIT_PROBE_AFTER_SQL: &str = "min(3600,120*(1<<min(max(c.failures-3,0),16)))";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct CircuitIncident {
    pub id: String,
    pub chat_id: i64,
    pub thread_id: i64,
    pub producer: String,
    pub cause: String,
    pub opened_at: i64,
    pub last_failure_at: i64,
    pub failures: i64,
    pub resolved_at: Option<i64>,
    pub resolution: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CircuitConsoleTarget {
    pub session: i64,
    pub native: String,
    pub workspace: String,
}

fn circuit_console_target_on(
    conn: &Connection,
    key: SessionKey,
    human: i64,
) -> Result<Option<CircuitConsoleTarget>> {
    if super::stopping::fenced_on(conn, key)? || super::maintenance_writer_held_on(conn, key)? {
        return Ok(None);
    }
    let rejected = super::routed_portable::claude_rejected_before_work("later");
    Ok(conn.query_row(
        &format!("SELECT s.id,t.native_thread_id,s.cwd
         FROM sessions s
         JOIN turns t ON t.id=(SELECT max(p.id) FROM turns p
             WHERE p.session_id=s.id AND p.status='completed' AND p.native_thread_id IS NOT NULL)
         JOIN conversation_entry_generations g ON g.session_id=s.id
         WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND s.busy=0 AND s.cwd IS NOT NULL
           AND t.from_user_id=?3 AND t.status='completed' AND t.execution_harness='claude'
           AND t.execution_generation=g.generation
           AND NOT EXISTS(SELECT 1 FROM turns p WHERE p.session_id=s.id AND p.status='running')
           AND NOT EXISTS(SELECT 1 FROM turns later
               WHERE later.session_id=s.id AND later.id>t.id AND (
                   EXISTS(SELECT 1 FROM bot_state
                       WHERE key='claude_console_unreleased:'||later.id
                         AND value=json_quote(later.resident_attempt))
                   OR (later.native_thread_id IS NOT NULL AND NOT (
                       later.status='failed'
                       AND later.from_user_id=t.from_user_id
                       AND later.execution_harness IS t.execution_harness
                       AND later.execution_generation IS t.execution_generation
                       AND later.execution_native_scope IS t.execution_native_scope
                       AND later.native_thread_id=t.native_thread_id
                       AND {rejected}
                   ))
               ))
           AND NOT EXISTS(SELECT 1 FROM interaction_instructions i WHERE i.session_id=s.id
               AND (i.phase IN ('uncertain','submitting','steering')
                    OR coalesce(json_extract(i.doc,'$.native_claude_resume_fenced'),0)=1))"),
        params![key.chat_id, key.thread_id, human],
        |row| Ok(CircuitConsoleTarget {
            session: row.get(0)?,
            native: row.get(1)?,
            workspace: row.get(2)?,
        }),
    ).optional()?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CircuitOutcome {
    /// Nothing changed (success without an open circuit, or a repeated attempt).
    Quiet,
    /// A failure counted toward a streak that has not reached the threshold.
    Counting(i64),
    /// This failure opened a new durable incident.
    Opened(CircuitIncident),
    /// The circuit was already open; the same incident counted another failure.
    Held(CircuitIncident),
    /// A completed turn proved the failing segment works again.
    Closed(CircuitIncident),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CircuitPolicy {
    pub threshold: usize,
    pub window_seconds: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SilentOriginal {
    pub id: String,
    pub human_id: i64,
    pub target: SessionKey,
    pub phase: String,
    pub captured_at: String,
    pub origin_message: Option<i64>,
}

/// A paired human original waiting for its native session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WaitingOriginal {
    pub id: String,
    pub target: SessionKey,
    /// The Gateway session of the target: the console's topic identifier.
    pub session: i64,
    /// UNIX seconds.
    pub captured_at: i64,
    /// Already pasted into the running turn, awaiting its native receipt.
    pub steering: bool,
}

const CUTOFF_KEY: &str = "silence_supervision:activated_at";
const NOTICE_SINCE_KEY: &str = "silence_supervision:notice_since";

fn incident_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<CircuitIncident> {
    Ok(CircuitIncident {
        id: r.get(0)?,
        chat_id: r.get(1)?,
        thread_id: r.get(2)?,
        producer: r.get(3)?,
        cause: r.get(4)?,
        opened_at: r.get(5)?,
        last_failure_at: r.get(6)?,
        failures: r.get(7)?,
        resolved_at: r.get(8)?,
        resolution: r.get(9)?,
    })
}

const INCIDENT_COLUMNS: &str =
    "id,chat_id,thread_id,producer,cause,opened_at,last_failure_at,failures,resolved_at,resolution";

fn open_incident_on(conn: &Connection, key: SessionKey) -> Result<Option<CircuitIncident>> {
    Ok(conn
        .query_row(
            &format!("SELECT {INCIDENT_COLUMNS} FROM turn_circuit_incidents WHERE chat_id=?1 AND thread_id=?2 AND resolved_at IS NULL"),
            params![key.chat_id, key.thread_id],
            incident_row,
        )
        .optional()?)
}

impl Store {
    pub(crate) fn owned_console_keys(
        &self,
        chat: i64,
        human: i64,
        live: &[i64],
    ) -> Result<Vec<SessionKey>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query = conn.prepare(
            "SELECT s.thread_id FROM sessions s
             JOIN json_each(?3) live ON live.value=s.id
             WHERE s.chat_id=?1 AND s.creator_user_id=?2 AND s.thread_id>0
             ORDER BY (SELECT max(coalesce(t.completed_at,t.started_at)) FROM turns t
                       WHERE t.session_id=s.id),s.id",
        )?;
        let rows = query.query_map(params![chat, human, serde_json::to_string(live)?], |row| {
            Ok(SessionKey::new(chat, Some(row.get(0)?)))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn console_budget_target(
        &self,
        key: SessionKey,
        human: i64,
    ) -> Result<Option<CircuitConsoleTarget>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let Some(target) = circuit_console_target_on(&conn, key, human)? else {
            return Ok(None);
        };
        let work_pending = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_instructions
                 WHERE session_id=?1 AND phase IN ('queued','retained_unsent'))
                OR EXISTS(SELECT 1 FROM gateway_goals
                 WHERE chat_id=?2 AND thread_id=?3 AND (status='active' OR pending_dispatch!=0))
                OR EXISTS(SELECT 1 FROM interaction_goal_controls
                 WHERE target_chat=?2 AND target_topic=?3 AND phase IN ('prepared','claimed','submitted','uncertain'))",
            params![target.session, key.chat_id, key.thread_id],
            |row| row.get::<_, bool>(0),
        )?;
        Ok((!work_pending).then_some(target))
    }

    pub(crate) fn circuit_console_target(
        &self,
        key: SessionKey,
        human: i64,
    ) -> Result<Option<CircuitConsoleTarget>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        circuit_console_target_on(&conn, key, human)
    }

    pub(crate) fn claim_console_health_notice(
        &self,
        observed: &CircuitIncident,
        cause: &str,
    ) -> Result<bool> {
        let key = SessionKey::new(observed.chat_id, Some(observed.thread_id));
        let state = format!("console_health_notices:{}:{}", key.chat_id, key.thread_id);
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if open_incident_on(&tx, key)?.as_ref() != Some(observed) {
            return Ok(false);
        }
        let prior: Option<String> = tx
            .query_row(
                "SELECT value FROM bot_state WHERE key=?1",
                [&state],
                |row| row.get(0),
            )
            .optional()?;
        let mut causes = match prior {
            Some(prior) => {
                let prior: Value = serde_json::from_str(&prior)?;
                if prior["incident"] == observed.id {
                    serde_json::from_value::<Vec<String>>(prior["causes"].clone())?
                } else {
                    Vec::new()
                }
            }
            None => Vec::new(),
        };
        if causes.iter().any(|reported| reported == cause) || causes.len() >= 8 {
            return Ok(false);
        }
        causes.push(cause.to_owned());
        tx.execute(
            "INSERT INTO bot_state(key,value) VALUES(?1,?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![
                state,
                json!({"incident":observed.id,"causes":causes}).to_string()
            ],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn circuit_close_on_console_health(
        &self,
        incident: &CircuitIncident,
        human: i64,
        observed: &CircuitConsoleTarget,
        now: i64,
    ) -> Result<bool> {
        let key = SessionKey::new(incident.chat_id, Some(incident.thread_id));
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if open_incident_on(&tx, key)?.as_ref() != Some(incident)
            || circuit_console_target_on(&tx, key, human)?.as_ref() != Some(observed)
        {
            return Ok(false);
        }
        tx.execute(
            "UPDATE turn_circuit_incidents SET resolved_at=?2,resolution='console_health_verified' WHERE id=?1",
            params![incident.id, now],
        )?;
        tx.execute(
            "DELETE FROM turn_failure_streaks WHERE chat_id=?1 AND thread_id=?2",
            params![key.chat_id, key.thread_id],
        )?;
        tx.commit()?;
        Ok(true)
    }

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

    /// Record one finished attempt in a topic. 'attempt' identifies the
    /// native attempt so two observers of the same turn count it once.
    pub(crate) fn circuit_record(
        &self,
        key: SessionKey,
        producer: &str,
        attempt: &str,
        failure: Option<&str>,
        now: i64,
        policy: CircuitPolicy,
    ) -> Result<CircuitOutcome> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let open = open_incident_on(&tx, key)?;
        let Some(raw) = failure else {
            tx.execute(
                "DELETE FROM turn_failure_streaks WHERE chat_id=?1 AND thread_id=?2",
                params![key.chat_id, key.thread_id],
            )?;
            let outcome = if let Some(mut incident) = open {
                tx.execute(
                    "UPDATE turn_circuit_incidents SET resolved_at=?2,resolution='turn_completed' WHERE id=?1",
                    params![incident.id, now],
                )?;
                incident.resolved_at = Some(now);
                incident.resolution = Some("turn_completed".into());
                CircuitOutcome::Closed(incident)
            } else {
                CircuitOutcome::Quiet
            };
            tx.commit()?;
            return Ok(outcome);
        };
        let cause = normalize_cause(raw);
        if let Some(mut incident) = open {
            let repeated: Option<String> = tx.query_row(
                "SELECT last_attempt FROM turn_circuit_incidents WHERE id=?1",
                [&incident.id],
                |r| r.get(0),
            )?;
            if repeated.as_deref() == Some(attempt) {
                tx.commit()?;
                return Ok(CircuitOutcome::Quiet);
            }
            tx.execute(
                "UPDATE turn_circuit_incidents SET failures=failures+1,last_failure_at=?2,last_attempt=?3 WHERE id=?1",
                params![incident.id, now, attempt],
            )?;
            incident.failures += 1;
            incident.last_failure_at = now;
            tx.commit()?;
            return Ok(CircuitOutcome::Held(incident));
        }
        let prior: Option<(String, String, Option<String>)> = tx
            .query_row(
                "SELECT cause,times,last_attempt FROM turn_failure_streaks WHERE chat_id=?1 AND thread_id=?2",
                params![key.chat_id, key.thread_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if prior.as_ref().and_then(|p| p.2.as_deref()) == Some(attempt) {
            tx.commit()?;
            return Ok(CircuitOutcome::Quiet);
        }
        let mut times: Vec<i64> = match &prior {
            Some((previous, times, _)) if *previous == cause => {
                serde_json::from_str(times).unwrap_or_default()
            }
            _ => Vec::new(),
        };
        times.push(now);
        // Consecutive same-cause failures whose span fits the window.
        times.retain(|at| now - at <= policy.window_seconds);
        let keep = policy.threshold.max(1);
        if times.len() > keep {
            times.drain(..times.len() - keep);
        }
        let outcome = if times.len() >= keep {
            let incident = CircuitIncident {
                id: Uuid::now_v7().to_string(),
                chat_id: key.chat_id,
                thread_id: key.thread_id,
                producer: producer.to_owned(),
                cause: cause.clone(),
                opened_at: now,
                last_failure_at: now,
                failures: times.len() as i64,
                resolved_at: None,
                resolution: None,
            };
            tx.execute(
                "INSERT INTO turn_circuit_incidents(id,chat_id,thread_id,producer,cause,opened_at,last_failure_at,failures,last_attempt) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![incident.id, key.chat_id, key.thread_id, producer, cause, now, now, incident.failures, attempt],
            )?;
            tx.execute(
                "DELETE FROM turn_failure_streaks WHERE chat_id=?1 AND thread_id=?2",
                params![key.chat_id, key.thread_id],
            )?;
            CircuitOutcome::Opened(incident)
        } else {
            tx.execute(
                "INSERT INTO turn_failure_streaks(chat_id,thread_id,cause,times,last_attempt) VALUES(?1,?2,?3,?4,?5)
                 ON CONFLICT(chat_id,thread_id) DO UPDATE SET cause=excluded.cause,times=excluded.times,last_attempt=excluded.last_attempt",
                params![key.chat_id, key.thread_id, cause, serde_json::to_string(&times)?, attempt],
            )?;
            CircuitOutcome::Counting(times.len() as i64)
        };
        tx.commit()?;
        Ok(outcome)
    }

    pub(crate) fn circuit_open(&self, key: SessionKey) -> Result<Option<CircuitIncident>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        open_incident_on(&conn, key)
    }

    pub(crate) fn circuits(&self, include_resolved: bool) -> Result<Vec<CircuitIncident>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut q = conn.prepare(&format!(
            "SELECT {INCIDENT_COLUMNS} FROM turn_circuit_incidents WHERE resolved_at IS NULL OR ?1 ORDER BY opened_at DESC LIMIT 64"
        ))?;
        let rows = q
            .query_map([include_resolved], incident_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Owner close after an explicit check; the incident keeps its history.
    pub(crate) fn circuit_close(
        &self,
        key: SessionKey,
        resolution: &str,
        now: i64,
    ) -> Result<Option<CircuitIncident>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let Some(mut incident) = open_incident_on(&tx, key)? else {
            return Ok(None);
        };
        tx.execute(
            "UPDATE turn_circuit_incidents SET resolved_at=?2,resolution=?3 WHERE id=?1",
            params![incident.id, now, resolution],
        )?;
        tx.execute(
            "DELETE FROM turn_failure_streaks WHERE chat_id=?1 AND thread_id=?2",
            params![key.chat_id, key.thread_id],
        )?;
        tx.commit()?;
        incident.resolved_at = Some(now);
        incident.resolution = Some(resolution.to_owned());
        Ok(Some(incident))
    }

    /// First supervision start. Originals captured before it are history and
    /// never receive a late status from this supervisor.
    pub(crate) fn supervision_cutoff(&self) -> Result<String> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT OR IGNORE INTO bot_state(key,value) VALUES(?1,?2)",
            params![CUTOFF_KEY, Utc::now().to_rfc3339()],
        )?;
        Ok(conn.query_row(
            "SELECT value FROM bot_state WHERE key=?1",
            [CUTOFF_KEY],
            |r| r.get(0),
        )?)
    }

    /// Human originals that are neither incorporated nor given a visible status.
    /// With `reactions_suffice`, an original still on its way (queued,
    /// submitting or steering) into the topic the human wrote it in is not
    /// silent: its reactions there (👀, then ✍) already show it, so the topic
    /// gets no text notice quoting it. It is listed again if it is retained,
    /// uncertain or rejected. An original relayed from another conversation
    /// keeps its notice where the human wrote it. Nor does one that the crossing
    /// to the new core found begun get a line: the crossing tells the person of
    /// it. That it did is not known here, so it stays counted until settled.
    pub(crate) fn silent_originals(
        &self,
        human: i64,
        captured_since: &str,
        captured_before: &str,
        limit: usize,
        reactions_suffice: bool,
    ) -> Result<Vec<SilentOriginal>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut q = conn.prepare(&format!(
            "SELECT i.id,i.phase,s.created_at,s.origin_message,json_extract(i.doc,'$.target.chat_id'),
                    json_extract(i.doc,'$.target.thread_id')
             FROM interaction_sources s JOIN interaction_instructions i ON i.input_id=s.id
             WHERE s.human_id=?1 AND {HUMAN_CHANNEL} AND julianday(s.created_at)>=julianday(?2)
               AND julianday(s.created_at)<=julianday(?3)
               AND i.phase IN ('queued','submitting','steering','retained_unsent','uncertain','rejected')
               AND {UNTOLD} AND (NOT ?5 OR {NOT_CROSSING})
               AND NOT (?5 AND i.phase IN ('queued','submitting','steering')
                 AND json_extract(i.doc,'$.origin.chat_id')=json_extract(i.doc,'$.target.chat_id')
                 AND COALESCE(json_extract(i.doc,'$.origin.thread_id'),0)
                     =COALESCE(json_extract(i.doc,'$.target.thread_id'),0))
             ORDER BY s.created_at,i.rowid LIMIT ?4"
        ))?;
        let rows = q
            .query_map(
                params![
                    human,
                    captured_since,
                    captured_before,
                    limit as i64,
                    reactions_suffice
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                        r.get::<_, Option<i64>>(5)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, phase, captured_at, origin_message, chat, thread)| {
                Some(SilentOriginal {
                    id,
                    human_id: human,
                    target: SessionKey::new(chat?, thread),
                    phase,
                    captured_at,
                    origin_message,
                })
            })
            .collect())
    }

    /// Paired human originals still waiting for their native session: not yet
    /// incorporated and not in a terminal or uncertain phase, captured since
    /// both `captured_since` and `not_before`. Oldest first, bounded.
    pub(crate) fn human_waiting(
        &self,
        human: i64,
        captured_since: &str,
        not_before: &str,
        limit: usize,
    ) -> Result<Vec<WaitingOriginal>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut q = conn.prepare(&format!(
            "SELECT i.id,s.created_at,json_extract(i.doc,'$.target.chat_id'),
                    json_extract(i.doc,'$.target.thread_id'),i.phase,
                    (SELECT ss.id FROM sessions ss
                      WHERE ss.chat_id=json_extract(i.doc,'$.target.chat_id')
                        AND ss.thread_id=COALESCE(json_extract(i.doc,'$.target.thread_id'),0))
             FROM interaction_sources s JOIN interaction_instructions i ON i.input_id=s.id
             WHERE s.human_id=?1 AND {HUMAN_CHANNEL} AND julianday(s.created_at)>=julianday(?2)
               AND julianday(s.created_at)>=julianday(?3)
               AND i.phase IN ('queued','submitting','steering','retained_unsent')
               AND COALESCE(json_extract(i.doc,'$.native_input_accepted'),0)=0
               AND json_type(i.doc,'$.late_context') IS NULL
             ORDER BY s.created_at,i.rowid LIMIT ?4"
        ))?;
        let rows = q
            .query_map(
                params![human, captured_since, not_before, limit as i64],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<i64>>(5)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, captured_at, chat, thread, phase, session)| {
                let at = chrono::DateTime::parse_from_rfc3339(&captured_at).ok()?;
                Some(WaitingOriginal {
                    id,
                    target: SessionKey::new(chat?, thread),
                    session: session?,
                    captured_at: at.timestamp(),
                    steering: phase == "steering",
                })
            })
            .collect())
    }

    /// Since when a silent original still gets its line, for a supervisor that
    /// started at `cutoff`. The supervisor could not see the person's messages
    /// for a time ([`HUMAN_CHANNEL`]): what it had missed until a day before it
    /// first started with that repaired stays counted, for the owner to settle
    /// ([`Self::silent_settle`]), and gets no line weeks late. Set once: a
    /// message captured before a later outage gets its line, however long.
    pub(crate) fn silence_notice_since(&self, cutoff: &str) -> Result<String> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT OR IGNORE INTO bot_state(key,value) VALUES(?1,?2)",
            params![
                NOTICE_SINCE_KEY,
                (Utc::now() - chrono::Duration::days(1)).to_rfc3339()
            ],
        )?;
        Ok(conn.query_row(
            "SELECT CASE WHEN julianday(value)>julianday(?2) THEN value ELSE ?2 END
             FROM bot_state WHERE key=?1",
            params![NOTICE_SINCE_KEY, cutoff],
            |r| r.get(0),
        )?)
    }

    /// The owner says, with a reason, that one original without a status needs
    /// none: it stops counting as silent. It is not a status shown to the
    /// person, nothing is sent, and its delivery stays as it is. Refused for
    /// one that is unknown, still on its way, served or already told.
    pub(crate) fn silent_settle(
        &self,
        human: i64,
        instruction: &str,
        reason: &str,
        now: i64,
    ) -> Result<Value> {
        let reason = reason.trim();
        anyhow::ensure!(
            !reason.is_empty() && reason.len() <= 512,
            "A reason of at most 512 bytes is required"
        );
        let conn = self.conn.lock().expect("store mutex poisoned");
        let settled = conn.execute(
            &format!(
                "INSERT OR IGNORE INTO original_silence_settled(instruction,human_id,reason,at)
                 SELECT i.id,s.human_id,?3,?4
                 FROM interaction_sources s JOIN interaction_instructions i ON i.input_id=s.id
                 WHERE i.id=?1 AND s.human_id=?2 AND {}",
                settleable()
            ),
            params![instruction, human, reason, now],
        )? == 1;
        let (reason, at) = settled_on(&conn, instruction, human)?
            .context("No original of yours without a status has this ID")?;
        Ok(
            json!({"instruction": instruction, "settled": settled, "reason": reason,
            "settled_at": at, "resent": false}),
        )
    }

    /// The oldest originals the owner may settle, without their text. `crossing`
    /// names the move that took one: its own record says whether the person was
    /// told. Settling some shows the next.
    pub(crate) fn silent_settleable(&self, human: i64, limit: usize) -> Result<Vec<Value>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let cutoff = conn
            .query_row(
                "SELECT value FROM bot_state WHERE key=?1",
                [CUTOFF_KEY],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        let mut q = conn.prepare(&format!(
            "SELECT i.id,json_extract(i.doc,'$.target.thread_id'),i.phase,s.created_at,
                    json_extract(i.doc,'$.moved.act')
             FROM interaction_sources s JOIN interaction_instructions i ON i.input_id=s.id
             WHERE s.human_id=?1 AND julianday(s.created_at)>=julianday(?2) AND {}
             ORDER BY s.created_at,i.rowid LIMIT ?3",
            settleable()
        ))?;
        let rows = q.query_map(params![human, cutoff, limit as i64], |r| {
            Ok(
                json!({"instruction": r.get::<_, String>(0)?, "topic": r.get::<_, Option<i64>>(1)?,
                "phase": r.get::<_, String>(2)?, "captured_at": r.get::<_, String>(3)?,
                "crossing": r.get::<_, Option<String>>(4)?}),
            )
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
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

    /// Durable claim that one original's status is (being) made visible. Lost
    /// for one that is not as it was found, in the `phase` its line would speak
    /// of: taken, ended, settled by the owner, or closed or taken over by a
    /// crossing. The next pass looks at it again.
    pub(crate) fn original_status_claim(
        &self,
        instruction: &str,
        human: i64,
        phase: &str,
        kind: &str,
        now: i64,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.execute(
            &format!(
                "INSERT OR IGNORE INTO original_supervision_status(instruction,human_id,kind,at)
                 SELECT i.id,?2,?3,?4 FROM interaction_instructions i
                 WHERE i.id=?1 AND i.phase=?5 AND {UNTOLD} AND {NOT_CROSSING}"
            ),
            params![instruction, human, kind, now, phase],
        )? == 1)
    }

    /// A reply notice to the human's own message is visible status for every
    /// original captured from that message.
    pub(crate) fn original_status_by_origin(
        &self,
        chat: i64,
        message: i64,
        kind: &str,
        now: i64,
    ) -> Result<usize> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.execute(
            "INSERT OR IGNORE INTO original_supervision_status(instruction,human_id,kind,at)
             SELECT i.id,s.human_id,?3,?4 FROM interaction_sources s
             JOIN interaction_instructions i ON i.input_id=s.id
             WHERE s.origin_chat=?1 AND s.origin_message=?2",
            params![chat, message, kind, now],
        )?)
    }

    /// The one status line shown as a reply to a human message, if any.
    /// Later statuses for that message edit this line instead of adding one.
    pub(crate) fn status_line(&self, chat: i64, origin_message: i64) -> Result<Option<i64>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                "SELECT status_message FROM original_status_lines WHERE chat_id=?1 AND origin_message=?2",
                params![chat, origin_message],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub(crate) fn set_status_line(
        &self,
        chat: i64,
        origin_message: i64,
        status_message: i64,
        now: i64,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO original_status_lines(chat_id,origin_message,status_message,at) VALUES(?1,?2,?3,?4)
             ON CONFLICT(chat_id,origin_message) DO UPDATE SET status_message=excluded.status_message,at=excluded.at",
            params![chat, origin_message, status_message, now],
        )?;
        conn.execute(
            "DELETE FROM original_status_lines WHERE at<?1",
            [now - 30 * 86400],
        )?;
        Ok(())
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

    /// Owner-only, text-free projection for an independent observer.
    pub(crate) fn supervision_projection(
        &self,
        human: i64,
        captured_since: &str,
        silent_before: &str,
        now: i64,
    ) -> Result<Value> {
        let open = self.circuits(false)?;
        // The observer counts every original still waiting without a status.
        let silent = self.silent_originals(human, captured_since, silent_before, 64, false)?;
        let oldest = silent
            .first()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(&s.captured_at).ok())
            .map(|at| now - at.timestamp());
        Ok(json!({
            "schema": "telecodex.gateway-supervision/v1",
            "observed_at": now,
            "open_circuits": open.iter().map(|c| json!({
                "incident": c.id, "topic": c.thread_id, "producer": c.producer,
                "opened_at": c.opened_at, "last_failure_at": c.last_failure_at,
                "failures": c.failures,
                "next_probe_at": c.last_failure_at + circuit_probe_after(c.failures),
            })).collect::<Vec<_>>(),
            "silent_originals": silent.len(),
            "oldest_silent_seconds": oldest,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POLICY: CircuitPolicy = CircuitPolicy {
        threshold: 3,
        window_seconds: 60,
    };

    #[test]
    fn console_health_keeps_a_completed_binding_after_proven_root_rejection() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults)?;
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults)?;
        let later = {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE sessions SET cwd='/fixture' WHERE id=?1",
                [session.id],
            )?;
            conn.execute(
                "INSERT OR REPLACE INTO conversation_entry_generations(session_id,generation)
                 VALUES(?1,'current')",
                [session.id],
            )?;
            conn.execute(
                "INSERT INTO turns(session_id,from_user_id,prompt,status,started_at,native_thread_id,
                    execution_harness,execution_generation,execution_native_scope)
                 VALUES(?1,100,'earlier','completed','2026-12-18','native','claude','current','scope'),
                       (?1,100,'later','failed','2026-12-18','native','claude','current','scope')",
                [session.id],
            )?;
            let later = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO interaction_sources(id,human_id,channel,event_id,update_id,origin_chat,origin_thread,doc,created_at)
                 VALUES('source',100,'telegram','event',77,100,7,'{}','2026-12-18')",
                [],
            )?;
            conn.execute(
                "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
                 VALUES('root','source',?1,1,'rejected',?2,'fixture')",
                params![session.id, json!({"local_turn":later,"native_thread":"native"}).to_string()],
            )?;
            later
        };
        assert!(store.circuit_console_target(key, 100)?.is_none());
        store.save_bot_state(&format!("execution_root:{later}"), r#""root""#)?;
        assert_eq!(
            store.circuit_console_target(key, 100)?.unwrap().native,
            "native"
        );
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE turns SET execution_native_scope='other' WHERE id=?1",
                [later],
            )?;
        }
        assert!(store.circuit_console_target(key, 100)?.is_none());
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE turns SET execution_native_scope='scope' WHERE id=?1",
                [later],
            )?;
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                 VALUES(77,'{}','handled','fixture','2026-12-18')",
                [],
            )?;
            conn.execute(
                "INSERT INTO native_input_receipts(update_id,native_thread,native_turn,observed_at)
                 VALUES(77,'native','late-receipt','2026-12-18')",
                [],
            )?;
        }
        assert!(store.circuit_console_target(key, 100)?.is_none());
        Ok(())
    }

    #[test]
    fn console_health_requires_unchanged_idle_owner_and_incident() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults)?;
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults)?;
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE sessions SET cwd='/fixture' WHERE id=?1",
                [session.id],
            )?;
            conn.execute(
                "INSERT OR REPLACE INTO conversation_entry_generations(session_id,generation)
                 VALUES(?1,'current')",
                [session.id],
            )?;
            conn.execute(
                "INSERT INTO turns(session_id,from_user_id,prompt,status,started_at,native_thread_id,
                    execution_harness,execution_generation)
                 VALUES(?1,100,'fixture','completed','2026-12-18','native','claude','current')",
                [session.id],
            )?;
        }
        for number in 1..=3 {
            store.circuit_record(
                key,
                "fixture",
                &number.to_string(),
                Some("same"),
                number,
                POLICY,
            )?;
        }
        let incident = store.circuit_open(key)?.unwrap();
        assert!(store.claim_console_health_notice(&incident, "busy")?);
        assert!(!store.claim_console_health_notice(&incident, "busy")?);
        assert!(store.claim_console_health_notice(&incident, "composer")?);
        assert!(store.circuit_console_target(key, 101)?.is_none());
        let target = store.circuit_console_target(key, 100)?.unwrap();
        assert_eq!(
            store.owned_console_keys(100, 100, &[9999, session.id])?,
            [key]
        );
        assert!(
            store
                .owned_console_keys(100, 101, &[session.id])?
                .is_empty()
        );
        assert!(store.console_budget_target(key, 100)?.is_some());
        store.circuit_record(key, "fixture", "4", Some("same"), 4, POLICY)?;
        assert!(!store.circuit_close_on_console_health(&incident, 100, &target, 5)?);
        let changed = store.circuit_open(key)?.unwrap();
        assert!(!store.claim_console_health_notice(&incident, "unknown")?);
        assert!(!store.claim_console_health_notice(&changed, "busy")?);
        store.set_session_busy(key, true)?;
        assert!(store.console_budget_target(key, 100)?.is_none());
        assert!(!store.circuit_close_on_console_health(&changed, 100, &target, 6)?);
        store.set_session_busy(key, false)?;
        assert!(store.circuit_close_on_console_health(&changed, 100, &target, 7)?);
        assert!(store.circuit_open(key)?.is_none());
        assert!(!store.claim_console_health_notice(&changed, "unknown")?);
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO interaction_sources(id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                 VALUES('next',100,'conversation','next',100,7,'{}','2026-12-18')",
                [],
            )?;
            conn.execute(
                "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
                 VALUES('next','next',?1,1,'queued','{}','fixture')",
                [session.id],
            )?;
        }
        assert!(store.console_budget_target(key, 100)?.is_none());
        assert!(store.circuit_console_target(key, 100)?.is_some());
        Ok(())
    }

    /// #Refactor, 2026-12-09: a message written in a topic while its turn
    /// ran got a bot reply there quoting it ("recibido; se lo estoy
    /// entregando a la sesión"), read as the message being sent again. In the
    /// topic the human wrote in, reactions show a message on its way; a relay
    /// from the general conversation keeps its notice, and so does a same-topic
    /// message that is retained, uncertain or rejected.
    #[test]
    fn a_same_topic_original_on_its_way_needs_no_text_status() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults())?;
        let cutoff = store.supervision_cutoff()?;
        let at = Utc::now().to_rfc3339();
        let original = |id: &str, origin_thread: i64, phase: &str| -> Result<()> {
            let doc = json!({"origin":{"chat_id":100,"thread_id":origin_thread,"message_id":1},
                "target":{"chat_id":100,"thread_id":7}});
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO interaction_sources(id,human_id,channel,event_id,origin_chat,origin_thread,origin_message,doc,created_at)
                 VALUES(?1,100,'telegram:123',?1,100,?2,1,'{}',?3)",
                params![format!("source-{id}"), origin_thread, at],
            )?;
            conn.execute(
                "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
                 VALUES(?1,?2,1,(SELECT COUNT(*) FROM interaction_instructions),?3,?4,'fixture')",
                params![id, format!("source-{id}"), phase, doc.to_string()],
            )?;
            Ok(())
        };
        original("same-queued", 7, "queued")?;
        original("same-steering", 7, "steering")?;
        original("relayed-queued", 1, "queued")?;
        original("same-retained", 7, "retained_unsent")?;
        original("same-uncertain", 7, "uncertain")?;
        let ids = |reactions_suffice: bool| -> Result<Vec<String>> {
            Ok(store
                .silent_originals(
                    100,
                    &cutoff,
                    &Utc::now().to_rfc3339(),
                    16,
                    reactions_suffice,
                )?
                .into_iter()
                .map(|original| original.id)
                .collect())
        };
        assert_eq!(
            ids(true)?,
            ["relayed-queued", "same-retained", "same-uncertain"]
        );
        // The observer still counts every original without a status.
        assert_eq!(ids(false)?.len(), 5);
        Ok(())
    }

    fn original_phase(store: &Store, id: &str) -> Result<String> {
        Ok(store.conn.lock().unwrap().query_row(
            "SELECT phase FROM interaction_instructions WHERE id=?1",
            [id],
            |r| r.get(0),
        )?)
    }

    /// 2026-12-28: some 250 retained inputs between sessions came before each
    /// message of the person, so the limit was reached without one of theirs.
    /// Those missed until then get no line weeks late: they stay counted until
    /// the owner settles each with a reason.
    #[test]
    fn the_person_is_seen_behind_any_number_of_inputs_and_only_the_owner_settles() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults())?;
        let ago = |hours: i64| (Utc::now() - chrono::Duration::hours(hours)).to_rfc3339();
        let cutoff = ago(1000);
        let add = |id: &str, channel: &str, phase: &str, at: String| -> Result<()> {
            let doc = json!({"origin":{"chat_id":100,"thread_id":7,"message_id":1},
                "target":{"chat_id":100,"thread_id":7}});
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO interaction_sources(id,human_id,channel,event_id,origin_chat,origin_thread,origin_message,doc,created_at)
                 VALUES(?1,100,?2,?1,100,7,1,'{}',?3)",
                params![format!("source-{id}"), channel, at],
            )?;
            conn.execute(
                "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
                 VALUES(?1,?2,1,(SELECT COUNT(*) FROM interaction_instructions),?3,?4,'fixture')",
                params![id, format!("source-{id}"), phase, doc.to_string()],
            )?;
            Ok(())
        };
        for n in 0..299 {
            add(
                &format!("peer-{n}"),
                "local-session",
                "retained_unsent",
                ago(900),
            )?;
        }
        for n in 0..32 {
            add(&format!("old-{n}"), "telegram:123", "rejected", ago(500))?;
        }
        add("recent", "telegram:123", "retained_unsent", ago(2))?;
        add("moving", "telegram:123", "queued", ago(2))?;
        let now = ago(0);
        let since = store.silence_notice_since(&cutoff)?;
        let lines = |since: &str| -> Result<Vec<String>> {
            let found = store.silent_originals(100, since, &now, 16, true)?;
            Ok(found.into_iter().map(|original| original.id).collect())
        };
        let counted = || -> Result<Value> {
            Ok(store.supervision_projection(100, &cutoff, &now, 0)?["silent_originals"].clone())
        };
        // What was missed holds back no line, and is not forgotten either.
        assert_eq!(lines(&since)?, ["recent"]);
        assert_eq!(counted()?, 34);
        // The boundary does not follow the clock: a supervisor back after days
        // still tells of what came before its outage. A new one starts at its cutoff.
        assert_eq!(store.silence_notice_since(&cutoff)?, since);
        assert_eq!(store.silence_notice_since(&now)?, now);

        for (id, reason) in [
            ("unknown", "read"),
            ("peer-0", "read"),
            ("moving", "read"),
            ("old-0", "  "),
        ] {
            assert!(store.silent_settle(100, id, reason, 5).is_err(), "{id}");
        }
        assert!(store.silent_settle(7, "old-0", "read", 5).is_err());
        let first = store.silent_settle(100, "old-0", "Answered later in the topic", 5)?;
        assert_eq!(first["settled"], true);
        let again = store.silent_settle(100, "old-0", "another reason", 6)?;
        assert_eq!(again["settled"], false);
        assert_eq!(again["reason"], "Answered later in the topic");
        assert_eq!(again["settled_at"], 5);
        assert_eq!(counted()?, 33);
        // Neither told to the person nor retired: only that it needs no status.
        assert_eq!(store.original_status("old-0")?, None);
        let status = store.original_delivery_status("old-0", 100, None)?;
        assert!(status.get("supervision").is_none());
        assert_eq!(status["silence_settled"]["at"], 5);
        assert_eq!(status["incorporation"]["phase"], "rejected");
        // Found silent, then settled: its claim is lost, and no line goes out.
        assert_eq!(lines(&since)?, ["recent"]);
        add("raced", "telegram:123", "retained_unsent", ago(1))?;
        assert_eq!(lines(&since)?, ["recent", "raced"]);
        store.silent_settle(100, "raced", "read", 5)?;
        assert!(!store.original_status_claim("raced", 100, "retained_unsent", "retained", 6)?);
        assert_eq!(store.original_status("raced")?, None);
        // Found silent, then closed or taken: nothing is said of a retry.
        for (set, id) in [
            ("phase='cancelled'", "closed"),
            ("phase='accepted'", "taken"),
            ("phase='uncertain'", "changed"),
            ("doc=json_set(doc,'$.native_input_accepted',1)", "reached"),
        ] {
            add(id, "telegram:123", "retained_unsent", ago(1))?;
            assert_eq!(lines(&since)?, ["recent", id]);
            store.conn.lock().unwrap().execute(
                &format!("UPDATE interaction_instructions SET {set} WHERE id=?1"),
                [id],
            )?;
            let claimed = store.original_status_claim(id, 100, "retained_unsent", "retained", 6)?;
            assert!(!claimed, "{id}");
            assert_eq!(store.original_status(id)?, None);
            let phase = |phase: &str| {
                store.conn.lock().unwrap().execute(
                    "UPDATE interaction_instructions SET phase=?2 WHERE id=?1",
                    [id, phase],
                )
            };
            // As it was before a move that is undone: eligible again.
            if id == "closed" {
                phase("retained_unsent")?;
                assert_eq!(lines(&since)?, ["recent", id]);
            }
            phase("cancelled")?;
        }
        // One that a crossing found begun: the crossing tells the person, and
        // whether it did is for the owner to say. Its move undone, it is like any other.
        add("cut", "telegram:123", "uncertain", ago(1))?;
        let cut = |set: &str| -> Result<()> {
            store.conn.lock().unwrap().execute(
                &format!("UPDATE interaction_instructions SET doc={set} WHERE id='cut'"),
                [],
            )?;
            Ok(())
        };
        cut("json_set(doc,'$.moved',json_object('act','m1','at',1,'as','cut'))")?;
        assert_eq!(lines(&since)?, ["recent"]);
        assert!(!store.original_status_claim("cut", 100, "uncertain", "uncertain", 6)?);
        assert_eq!(counted()?, 34);
        cut("json_remove(doc,'$.moved')")?;
        assert_eq!(lines(&since)?, ["recent", "cut"]);
        cut("json_set(doc,'$.moved',json_object('act','m1','at',1,'as','cut'))")?;
        // What waits to be sent does not hide what can be settled.
        for n in 0..70 {
            add(&format!("waits-{n}"), "telegram:123", "queued", ago(600))?;
        }
        store.supervision_cutoff()?;
        store.conn.lock().unwrap().execute(
            "UPDATE bot_state SET value=?2 WHERE key=?1",
            params![CUTOFF_KEY, cutoff],
        )?;
        let all = store.silent_settleable(100, 64)?;
        assert_eq!(all.len(), 33);
        assert_eq!(all[0]["instruction"], "old-1");
        assert_eq!(all[32]["instruction"], "cut");
        assert_eq!(all[32]["crossing"], "m1");
        store.silent_settle(100, "cut", "Told by the crossing m1", 7)?;
        assert_eq!(store.silent_settleable(100, 64)?.len(), 32);
        // One already told needs no settling.
        assert!(store.original_status_claim("recent", 100, "retained_unsent", "retained", 7)?);
        assert!(store.silent_settle(100, "recent", "read", 8).is_err());
        Ok(())
    }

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

    #[test]
    fn one_status_line_per_human_message() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        assert_eq!(store.status_line(100, 5).unwrap(), None);
        store.set_status_line(100, 5, 900, 1_000).unwrap();
        assert_eq!(store.status_line(100, 5).unwrap(), Some(900));
        store.set_status_line(100, 5, 901, 1_001).unwrap();
        assert_eq!(store.status_line(100, 5).unwrap(), Some(901));
        assert_eq!(store.status_line(100, 6).unwrap(), None);
    }

    #[test]
    fn causes_ignore_identifiers_and_numbers() {
        assert_eq!(
            normalize_cause(
                "console_native_continued_after_quota for 7894a564-34e5-5f7b-acfd-c8017fa4c5f9 turn 12794"
            ),
            normalize_cause(
                "console_native_continued_after_quota for b06dd61d-9969-5c58-8769-2b446e281ede turn 12809"
            ),
        );
        assert_ne!(
            normalize_cause("quota exhausted"),
            normalize_cause("worker unavailable")
        );
        assert_eq!(normalize_cause("   "), "unspecified");
    }

    #[test]
    fn three_same_cause_failures_within_window_open_once() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let key = SessionKey::new(100, Some(7));
        assert_eq!(
            store
                .circuit_record(key, "a", "t1", Some("boom"), 0, POLICY)
                .unwrap(),
            CircuitOutcome::Counting(1)
        );
        // A different cause restarts the streak.
        assert_eq!(
            store
                .circuit_record(key, "a", "t2", Some("other"), 1, POLICY)
                .unwrap(),
            CircuitOutcome::Counting(1)
        );
        assert_eq!(
            store
                .circuit_record(key, "a", "t3", Some("other"), 2, POLICY)
                .unwrap(),
            CircuitOutcome::Counting(2)
        );
        // The same attempt observed twice counts once.
        assert_eq!(
            store
                .circuit_record(key, "a", "t3", Some("other"), 2, POLICY)
                .unwrap(),
            CircuitOutcome::Quiet
        );
        // Failures farther apart than the window do not accumulate.
        assert_eq!(
            store
                .circuit_record(key, "a", "t4", Some("other"), 100, POLICY)
                .unwrap(),
            CircuitOutcome::Counting(1)
        );
        assert_eq!(
            store
                .circuit_record(key, "a", "t5", Some("other"), 130, POLICY)
                .unwrap(),
            CircuitOutcome::Counting(2)
        );
        let CircuitOutcome::Opened(opened) = store
            .circuit_record(key, "a", "t6", Some("other"), 150, POLICY)
            .unwrap()
        else {
            panic!("third same-cause failure within 60 s opens");
        };
        let CircuitOutcome::Held(held) = store
            .circuit_record(key, "b", "t7", Some("new"), 151, POLICY)
            .unwrap()
        else {
            panic!("an open circuit keeps its single incident");
        };
        assert_eq!((held.id.as_str(), held.failures), (opened.id.as_str(), 4));
        let CircuitOutcome::Closed(closed) = store
            .circuit_record(key, "human", "t8", None, 160, POLICY)
            .unwrap()
        else {
            panic!("a completed turn closes the circuit");
        };
        assert_eq!(closed.id, opened.id);
        assert!(store.circuit_open(key).unwrap().is_none());
        assert_eq!(store.circuits(true).unwrap().len(), 1);
    }

    #[test]
    fn failed_probes_double_the_wait_up_to_an_hour() {
        let waits: Vec<i64> = (1..=10).map(circuit_probe_after).collect();
        assert_eq!(
            waits,
            [120, 120, 120, 240, 480, 960, 1920, 3600, 3600, 3600]
        );
        assert_eq!(circuit_probe_after(i64::MAX), CIRCUIT_PROBE_MAX_SECONDS);
        // The SQL selection uses the same schedule.
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let conn = store.conn.lock().unwrap();
        for failures in [1_i64, 3, 4, 7, 8, 176, i64::MAX] {
            let sql: i64 = conn
                .query_row(
                    &format!("SELECT {CIRCUIT_PROBE_AFTER_SQL} FROM (SELECT ?1 AS failures) c"),
                    [failures],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(sql, circuit_probe_after(failures), "failures={failures}");
        }
    }

    /// Acceptance (stability plan P0 "Detectar silencio y cortar tormentas"):
    #[test]
    fn human_waiting_lists_unincorporated_originals_until_their_turn_settles() -> Result<()> {
        use crate::interaction::{ForegroundEngine, InteractionConfig, ReturnRoute, SourceInput};
        use crate::models::TurnRequest;
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let key = SessionKey::new(100, Some(7));
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":7,"name":"Game","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))?;
        assert!(cfg.supervision.human_waiting && cfg.supervision.human_waiting_dir.is_none());
        let (_, worker) = cfg.portable_route(key).unwrap();
        let store = Store::open(file.path(), &[100], &defaults)?;
        let session = store.ensure_session(key, 100, &defaults)?;
        store.conn.lock().unwrap().execute(
            "INSERT INTO bot_state(key,value) VALUES('telegram_identity',?1)",
            [json!({"id":123}).to_string()],
        )?;
        let cutoff = store.supervision_cutoff()?;
        let admit = |update: i64| -> Result<crate::interaction::Instruction> {
            let source = SourceInput {
                channel: "telegram:123".into(),
                event_id: update.to_string(),
                update_id: Some(update),
                human_id: 100,
                target_sessions: vec![session.id],
                origin: ReturnRoute {
                    chat_id: 100,
                    thread_id: 7,
                    message_id: Some(update),
                },
                text: format!("Human original {update}"),
                telegram_files: vec![],
                telegram_album_members: vec![],
                tribu_source: None,
                transcription: None,
            };
            let raw = json!({"update_id":update,"direct_human_text":true,"message":{
                "date":0,"message_id":update,"message_thread_id":7,"from":{"id":100,"is_bot":false,"first_name":"Human"},
                "chat":{"id":100,"type":"supergroup"},"text":source.text}});
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES(?1,'initial')",
                [format!("stop_input_epoch:{update}")],
            )?;
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at) VALUES(?1,?2,'processing',?3,?4)",
                params![update, raw.to_string(), store.instance_id, now_string()],
            )?;
            drop(conn);
            Ok(store
                .interaction_admit_portable_topic(
                    &source,
                    key,
                    (ForegroundEngine::Claude, &worker.transport.source, false),
                    None,
                )?
                .0)
        };
        let past = "2000-01-01T00:00:00Z";
        let first = admit(51)?;
        let second = admit(52)?;
        let waiting = store.human_waiting(100, &cutoff, past, 16)?;
        assert_eq!(
            waiting.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(),
            [first.id.as_str(), second.id.as_str()]
        );
        assert!(
            waiting
                .iter()
                .all(|w| w.target == key && w.session == session.id && !w.steering)
        );
        // Older than the window: nobody counts as waiting.
        let future = (Utc::now() + chrono::Duration::seconds(60)).to_rfc3339();
        assert!(store.human_waiting(100, &cutoff, &future, 16)?.is_empty());
        // A refusal before native work keeps the original waiting (retained).
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: first.text.clone(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let (local, _) = store.begin_routed_portable(&first, &request)?.unwrap();
        store.finish_routed_portable(
            &first,
            local,
            &json!({"phase":"not_submitted","reason":"console_writer_busy"}),
            None,
            None,
        )?;
        assert_eq!(store.human_waiting(100, &cutoff, past, 16)?.len(), 2);
        // Marked incorporated by its native session: no longer waiting.
        store.conn.lock().unwrap().execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_input_accepted',1) WHERE id=?1",
            [&second.id],
        )?;
        let left = store.human_waiting(100, &cutoff, past, 16)?;
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, first.id);
        // Delivered in a late packet: it keeps its retained phase but nobody
        // waits for it any more.
        store.conn.lock().unwrap().execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.late_context',json('{\"state\":\"delivered_as_late_context\"}')) WHERE id=?1",
            [&first.id],
        )?;
        assert!(store.human_waiting(100, &cutoff, past, 16)?.is_empty());
        Ok(())
    }

    /// 176 failures every two seconds, two human originals and a supervisor
    /// restart. The circuit opens at the third failure, stays open across the
    /// restart, both originals have a status and there is a single incident.
    #[test]
    fn storm_of_176_failures_opens_one_durable_circuit_and_both_originals_get_status() -> Result<()>
    {
        use crate::interaction::{ForegroundEngine, InteractionConfig, ReturnRoute, SourceInput};
        use crate::models::TurnRequest;
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let key = SessionKey::new(100, Some(7));
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":7,"name":"Game","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))?;
        assert!(cfg.supervision.enabled);
        assert_eq!(
            (
                cfg.supervision.failure_threshold,
                cfg.supervision.failure_window_seconds
            ),
            (3, 60)
        );
        let policy = CircuitPolicy {
            threshold: 3,
            window_seconds: 60,
        };
        let (_, worker) = cfg.portable_route(key).unwrap();
        let (first, second, delivery_cutoff, supervision_cutoff, session_id) = {
            let store = Store::open(file.path(), &[100], &defaults)?;
            let session = store.ensure_session(key, 100, &defaults)?;
            store.conn.lock().unwrap().execute(
                "INSERT INTO bot_state(key,value) VALUES('telegram_identity',?1)",
                [json!({"id":123}).to_string()],
            )?;
            let delivery_cutoff = store.original_delivery_cutoff(None)?;
            let supervision_cutoff = store.supervision_cutoff()?;
            let admit = |update: i64| -> Result<crate::interaction::Instruction> {
                let source = SourceInput {
                    channel: "telegram:123".into(),
                    event_id: update.to_string(),
                    update_id: Some(update),
                    human_id: 100,
                    target_sessions: vec![session.id],
                    origin: ReturnRoute {
                        chat_id: 100,
                        thread_id: 7,
                        message_id: Some(update),
                    },
                    text: format!("Human original {update}"),
                    telegram_files: vec![],
                    telegram_album_members: vec![],
                    tribu_source: None,
                    transcription: None,
                };
                let raw = json!({"update_id":update,"direct_human_text":true,"message":{
                    "date":0,"message_id":update,"message_thread_id":7,"from":{"id":100,"is_bot":false,"first_name":"Human"},
                    "chat":{"id":100,"type":"supergroup"},"text":source.text}});
                let conn = store.conn.lock().unwrap();
                conn.execute(
                    "INSERT INTO bot_state(key,value) VALUES(?1,'initial')",
                    [format!("stop_input_epoch:{update}")],
                )?;
                conn.execute(
                    "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at) VALUES(?1,?2,'processing',?3,?4)",
                    params![update, raw.to_string(), store.instance_id, now_string()],
                )?;
                drop(conn);
                Ok(store
                    .interaction_admit_portable_topic(
                        &source,
                        key,
                        (ForegroundEngine::Claude, &worker.transport.source, false),
                        None,
                    )?
                    .0)
            };
            let request = |prompt: &str| TurnRequest {
                session_key: key,
                from_user_id: 100,
                prompt: prompt.into(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            };
            // Both human originals were refused before any native work.
            let first = admit(41)?;
            let second = admit(42)?;
            for input in [&first, &second] {
                let (local, _) = store
                    .begin_routed_portable(input, &request(&input.text))?
                    .unwrap();
                store.finish_routed_portable(
                    input,
                    local,
                    &json!({"phase":"not_submitted","reason":"console_native_continued_after_quota"}),
                    None,
                    None,
                )?;
            }
            assert_eq!(
                store
                    .original_delivery_candidates(100, &delivery_cutoff, None, 16)?
                    .len(),
                2
            );
            (
                first,
                second,
                delivery_cutoff,
                supervision_cutoff,
                session.id,
            )
        };
        let base = Utc::now().timestamp();
        // The merged topic turn-failure guard owns the Alerts incident of a
        // storm; it runs on the same settled turns.
        let alerts = crate::config::GoalRecoveryAlerts {
            command: vec!["synthetic-adapter".into()],
            human_id: 100,
            producer_id: "test-topic-turns".into(),
            receiving_scope: "fictional-human".into(),
            resource_ref: "fictional-gateway".into(),
            after_seconds: 600,
        };
        let settle = |s: &Store, status: &str, at: i64| -> Result<()> {
            let text = chrono::DateTime::from_timestamp(at, 0)
                .unwrap()
                .to_rfc3339();
            s.conn.lock().unwrap().execute(
                "INSERT INTO turns(session_id,from_user_id,prompt,status,started_at,completed_at) VALUES(?1,100,'round',?2,?3,?3)",
                params![session_id, status, text],
            )?;
            s.turn_failure_guard_prepare(
                100,
                Some(&alerts),
                at,
                &crate::store::NoticeVoice {
                    spanish: true,
                    general: None,
                    general_projected: false,
                },
            )?;
            Ok(())
        };
        let alert_incidents = |s: &Store| -> Result<(i64, i64)> {
            Ok(s.conn.lock().unwrap().query_row(
                "SELECT COUNT(DISTINCT incident),COUNT(*) FROM goal_recovery_alert_outbox WHERE producer='test-topic-turns'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        };
        let mut opened = None;
        let mut store = Some(Store::open(file.path(), &[100], &defaults)?);
        for n in 1..=176_i64 {
            if n == 90 {
                // Supervisor restart in the middle of the storm.
                drop(store.take());
                store = Some(Store::open(file.path(), &[100], &defaults)?);
            }
            let s = store.as_ref().unwrap();
            let at = base + 2 * (n - 1);
            settle(s, "failed", at)?;
            let cause = format!(
                "not_submitted console_native_continued_after_quota turn {}",
                12_000 + n
            );
            match s.circuit_record(
                key,
                "local-late-originals",
                &format!("turn:{n}"),
                Some(&cause),
                at,
                policy,
            )? {
                CircuitOutcome::Counting(count) => assert!(n < 3 && count == n),
                CircuitOutcome::Opened(incident) => {
                    assert_eq!(n, 3, "the circuit opens at the third failure");
                    opened = Some(incident);
                }
                CircuitOutcome::Held(incident) => {
                    assert!(n > 3);
                    assert_eq!(incident.id, opened.as_ref().unwrap().id, "single incident");
                    assert_eq!(incident.failures, n);
                }
                other => panic!("unexpected outcome {other:?} at failure {n}"),
            }
            if n == 4 {
                // The topic's one failure-episode notice stands for neither
                // message of the person: each gets one line of its own.
                let silent = s.silent_originals(
                    100,
                    &supervision_cutoff,
                    &Utc::now().to_rfc3339(),
                    16,
                    false,
                )?;
                assert_eq!(silent.len(), 2, "{silent:?}");
                for original in [&first, &second] {
                    assert!(s.original_status_claim(
                        &original.id,
                        100,
                        &original_phase(s, &original.id)?,
                        "circuit_open",
                        at
                    )?);
                    assert!(!s.original_status_claim(
                        &original.id,
                        100,
                        &original_phase(s, &original.id)?,
                        "circuit_open",
                        at
                    )?);
                }
            }
        }
        let store = store.unwrap();
        let opened = opened.unwrap();
        // Still open after the restart, one incident with every failure counted.
        let current = store.circuit_open(key)?.expect("circuit stays open");
        assert_eq!(current.id, opened.id);
        assert_eq!(current.failures, 176);
        assert_eq!(store.circuits(true)?.len(), 1);
        // One Alerts incident for the whole storm, across the restart.
        assert_eq!(alert_incidents(&store)?, (1, 1));
        // Both originals keep their status across the restart; none is silent.
        assert!(
            store
                .silent_originals(
                    100,
                    &supervision_cutoff,
                    &Utc::now().to_rfc3339(),
                    16,
                    false
                )?
                .is_empty()
        );
        for original in [&first, &second] {
            assert_eq!(
                store.original_status(&original.id)?.unwrap().0,
                "circuit_open"
            );
            assert_eq!(
                store.original_delivery_status(&original.id, 100, None)?["supervision"]["status"],
                "circuit_open"
            );
        }
        // Automatic redelivery is withheld while open; the originals stay retained.
        assert!(
            store
                .original_delivery_candidates(100, &delivery_cutoff, None, 16)?
                .is_empty()
        );
        let projection = store.supervision_projection(
            100,
            &supervision_cutoff,
            &Utc::now().to_rfc3339(),
            base + 400,
        )?;
        assert_eq!(projection["open_circuits"].as_array().unwrap().len(), 1);
        assert_eq!(projection["open_circuits"][0]["failures"], 176);
        assert_eq!(
            projection["open_circuits"][0]["next_probe_at"].as_i64(),
            projection["open_circuits"][0]["last_failure_at"]
                .as_i64()
                .map(|at| at + CIRCUIT_PROBE_MAX_SECONDS),
            "a circuit that kept failing waits the longest probe interval"
        );
        assert_eq!(projection["silent_originals"], 0);
        // Half open: once no failure is recent, the retained originals probe
        // the circuit by themselves instead of waiting for a human message
        // (#Refactor, 2026-12-08: two originals waited 87 minutes).
        // After 176 failures the first quiet interval no longer reopens it:
        // the probe wait doubled up to its bound (Antigravity, 2026-12-13:
        // about 640 automatic redeliveries into a session that could not open).
        store.conn.lock().unwrap().execute(
            "UPDATE turn_circuit_incidents SET last_failure_at=?1 WHERE resolved_at IS NULL",
            [Utc::now().timestamp() - CIRCUIT_PROBE_AFTER_SECONDS - 5],
        )?;
        assert!(
            store
                .original_delivery_candidates(100, &delivery_cutoff, None, 16)?
                .is_empty()
        );
        store.conn.lock().unwrap().execute(
            "UPDATE turn_circuit_incidents SET last_failure_at=?1 WHERE resolved_at IS NULL",
            [Utc::now().timestamp() - CIRCUIT_PROBE_MAX_SECONDS - 5],
        )?;
        assert_eq!(
            store
                .original_delivery_candidates(100, &delivery_cutoff, None, 16)?
                .len(),
            2
        );
        // One completed turn (the human's safe probe) closes it and redelivery resumes.
        settle(&store, "completed", base + 420)?;
        assert_eq!(
            alert_incidents(&store)?,
            (1, 2),
            "resolution revises the same incident"
        );
        assert!(matches!(
            store.circuit_record(key, "human", "turn:probe", None, base + 420, policy)?,
            CircuitOutcome::Closed(_)
        ));
        assert_eq!(
            store
                .original_delivery_candidates(100, &delivery_cutoff, None, 16)?
                .len(),
            2
        );
        Ok(())
    }
}
