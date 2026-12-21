//! Retain an authenticated owner-host inbox page before advancing its cursor.
//! Peer text is canonical source data, never a human original or admission.
use super::*;

/// Bounded source failure labels. Never serialize an adapter's raw errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReadFailure {
    OwnerSelectionUnavailable,
    AdapterUnavailable,
    AdapterDeadline,
    AdapterOutcomeUnconfirmed,
    InvalidAdapterResponse,
    LocalPageUnretained,
    Unknown,
}

impl std::fmt::Display for ReadFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::OwnerSelectionUnavailable => "Matrix inbox owner selection unavailable",
            Self::AdapterUnavailable => "Configured Matrix host unavailable",
            Self::AdapterDeadline => "Matrix host deadline expired; no automatic retry",
            Self::AdapterOutcomeUnconfirmed => "Matrix host outcome unconfirmed",
            Self::InvalidAdapterResponse => "Invalid bounded Matrix host response",
            Self::LocalPageUnretained => "Matrix inbox page not retained",
            Self::Unknown => "Matrix inbox failure stage unobserved",
        })
    }
}

impl std::error::Error for ReadFailure {}

/// Delivered mail that no admission took within this time raises an alert.
pub(crate) const UNTAKEN_ALERT_MS: i64 = 5 * 60 * 1000;
/// A reader that has not attempted a read for this long has stopped.
const STOPPED_AFTER_MS: i64 = 3 * 60 * 1000;
/// Taken jobs keep deduplicating at least as long as the mailbox keeps payloads.
const JOB_RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// Remove the foreign keys an unreleased schema put on distribution state:
/// retained originals and sessions are compacted or replaced independently,
/// and a job must outlive its payload to keep deduplicating.
pub(in crate::store) fn migrate_distribution_on(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    for (table, create, columns) in [
        (
            "distribution_jobs",
            "CREATE TABLE distribution_jobs(
               id TEXT PRIMARY KEY, sender TEXT NOT NULL, message_id TEXT NOT NULL,
               message_hash TEXT NOT NULL, effect TEXT NOT NULL, destination INTEGER NOT NULL,
               human_id INTEGER NOT NULL, phase TEXT NOT NULL DEFAULT 'pending',
               created_at TEXT NOT NULL,
               UNIQUE(sender,message_id,effect,destination))",
            "id,sender,message_id,message_hash,effect,destination,human_id,phase,created_at",
        ),
        (
            "mailbox_observations",
            "CREATE TABLE mailbox_observations(
               session_id INTEGER PRIMARY KEY,
               attempted_ms INTEGER NOT NULL, succeeded_ms INTEGER, failure TEXT)",
            "session_id,attempted_ms,succeeded_ms,failure",
        ),
    ] {
        let keyed: i64 = tx.query_row(
            "SELECT count(*) FROM pragma_foreign_key_list(?1)",
            [table],
            |r| r.get(0),
        )?;
        if keyed > 0 {
            tx.execute_batch(&format!(
                "ALTER TABLE {table} RENAME TO {table}_keyed;
                 {create};
                 INSERT INTO {table}({columns}) SELECT {columns} FROM {table}_keyed;
                 DROP TABLE {table}_keyed;"
            ))?;
        }
    }
    for (column, kind) in [
        ("created_ms", "INTEGER"),
        ("taken_ms", "INTEGER"),
        ("request", "TEXT"),
    ] {
        super::super::add_column_if_missing(&tx, "distribution_jobs", column, kind)?;
    }
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS distribution_jobs_destination
           ON distribution_jobs(destination,human_id,phase)",
    )?;
    tx.commit()?;
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    human: i64,
    entry: SessionKey,
    session: i64,
    binding: String,
    epoch: String,
    native: String,
    pub owner: MatrixAuthor,
    pub channel: String,
    pub after: u64,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Item {
    inbox_sequence: u64,
    message_id: String,
    message_hash: String,
    author: MatrixAuthor,
    thread_id: String,
    destination: Value,
    response_context: Value,
    coordination: Value,
    text: Option<String>,
    state: String,
    /// Omitted unless set, so a retained group original stays byte-identical
    /// to the operator's projection (the reply path compares them exactly).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    mailbox: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Page {
    schema: String,
    source: MatrixAuthor,
    channel_id: String,
    after: u64,
    next_cursor: u64,
    items: Vec<Item>,
    page_full: bool,
    meaning: String,
}
impl Selection {
    pub(in crate::store) fn belongs(
        &self,
        human: i64,
        entry: SessionKey,
        source: &crate::store::HeartbeatInboxSource,
    ) -> bool {
        self.human == human
            && self.entry == entry
            && self.owner == source.source
            && self.channel == source.channel_id
    }
}
/// Claim one observation of an existing intent. A process interruption may
/// consume this attempt. It cannot authorize or repeat the native send.
pub(in crate::store) fn claim_response_receipt_on(
    conn: &Connection,
    selection: &Selection,
    now_ms: i64,
) -> Result<Option<(String, Value)>> {
    let candidate: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT rowid, message_id, json_extract(handling, '$.intent')
             FROM interaction_matrix_inbox
             WHERE entry_session=?1 AND human_id=?2 AND binding=?3 AND epoch=?4
                 AND native=?5 AND owner=?6 AND channel=?7
                 AND json_extract(handling, '$.phase') IN ('submitting','submitted','uncertain')
                 AND json_type(handling, '$.intent')='object'
                 AND json_extract(handling, '$.intent.effect_not_after_ms')<=?8
                 AND COALESCE(json_extract(handling, '$._receipt_checks.at_ms'), 0)
                     <=?8-CASE json_extract(handling, '$._receipt_checks.count')
                         WHEN 1 THEN 600000
                         WHEN 2 THEN 3600000
                         ELSE 86400000
                     END
             ORDER BY COALESCE(json_extract(handling, '$._receipt_checks.at_ms'), 0),
                 rowid DESC LIMIT 1",
            params![
                selection.session,
                selection.human,
                selection.binding,
                selection.epoch,
                selection.native,
                serde_json::to_string(&selection.owner)?,
                selection.channel,
                now_ms
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((row, message, raw)) = candidate else {
        return Ok(None);
    };
    let intent: Value = serde_json::from_str(&raw)?;
    anyhow::ensure!(
        intent["source"] == serde_json::to_value(&selection.owner)?
            && intent["channel_id"] == selection.channel
            && intent["parent"]["message_id"] == message
            && intent["send_id"].as_str().is_some_and(canonical_uuid),
        "Retained response receipt owner or intent changed"
    );
    conn.execute(
        "UPDATE interaction_matrix_inbox SET handling=json_set(handling, '$._receipt_checks',
             json_object('at_ms', ?1, 'count',
                 MIN(COALESCE(json_extract(handling, '$._receipt_checks.count'), 0)+1, 3)))
         WHERE rowid=?2",
        params![now_ms, row],
    )?;
    Ok(Some((message, intent)))
}

fn key(s: &Selection) -> String {
    format!(
        "matrix-inbox-cursor:{}",
        digest(&json!([
            s.human, s.session, s.binding, s.epoch, s.owner, s.channel
        ]))
    )
}
fn author(value: &MatrixAuthor) -> Result<()> {
    MatrixDestination::Body {
        being_ref: value.being_ref.clone(),
        embodiment_id: value.embodiment_id.clone(),
    }
    .validate()
}
fn cursor(conn: &Connection, s: &Selection) -> Result<u64> {
    Ok(conn
        .query_row("SELECT value FROM bot_state WHERE key=?1", [key(s)], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
        .map(|v| v.parse::<u64>())
        .transpose()?
        .unwrap_or(0))
}
/// The inbox cursor of the configured owner and channel under the entry's
/// current binding (#1823 P6b transfer inventory): 0 when none was kept.
pub(in crate::store) fn transfer_cursor_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    owner: &MatrixAuthor,
    channel: &str,
) -> Result<u64> {
    let (session, native) = super::super::presentation::entry_on(conn, human, entry)?;
    let selected = Selection {
        human,
        entry,
        session,
        binding: super::super::presentation::entry_binding(conn, human, entry, session)?,
        epoch: super::super::stopping::admission_epoch_on(conn, entry)?,
        native,
        owner: owner.clone(),
        channel: channel.into(),
        after: 0,
    };
    cursor(conn, &selected)
}
fn current(conn: &Connection, s: &Selection) -> Result<bool> {
    let (session, native) = super::super::presentation::entry_on(conn, s.human, s.entry)?;
    Ok(session == s.session
        && native == s.native
        && super::super::presentation::entry_binding(conn, s.human, s.entry, session)? == s.binding
        && super::super::stopping::admission_epoch_on(conn, s.entry)? == s.epoch
        && !super::super::stopping::fenced_on(conn, s.entry)?
        && !super::super::maintenance_writer_held_on(conn, s.entry)?)
}
fn identity(item: &Item) -> Result<Value> {
    let mut value = serde_json::to_value(item)?;
    let fields = value.as_object_mut().context("Inbox source object")?;
    fields.remove("inbox_sequence");
    fields.remove("mailbox");
    Ok(value)
}
impl Store {
    /// The receiver tick reserves at most one model-free mailbox read per
    /// minute. No producer contract, native return slot or attempt is used.
    pub(crate) fn mailbox_observation_begin(
        &self,
        human: i64,
        entry: SessionKey,
        now_ms: i64,
    ) -> Result<Option<(i64, i64)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        // No integrating conversation yet: nothing can take the mail, so the
        // mailbox keeps it (and reports it as delivered, not taken).
        let Ok((session, native)) = super::super::presentation::entry_on(&conn, human, entry)
        else {
            return Ok(None);
        };
        if native.is_empty()
            || super::super::stopping::fenced_on(&conn, entry)?
            || super::super::maintenance_writer_held_on(&conn, entry)?
        {
            return Ok(None);
        }
        let count = conn.execute(
            "INSERT INTO mailbox_observations(session_id,attempted_ms) VALUES(?1,?2)
             ON CONFLICT(session_id) DO UPDATE SET attempted_ms=excluded.attempted_ms
             WHERE mailbox_observations.attempted_ms<=?2-60000",
            params![session, now_ms],
        )?;
        Ok((count == 1).then_some((session, now_ms)))
    }

    /// Retention, the distribution jobs and the source cursor share one commit.
    /// A crash before it re-reads the same page; after it, the cursor has moved.
    pub(crate) fn mailbox_observation_finish(
        &self,
        scan: (i64, i64),
        read: Result<(Selection, Page)>,
        now_ms: i64,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let mut tx = conn.transaction()?;
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM mailbox_observations WHERE session_id=?1 AND attempted_ms=?2)",
            params![scan.0, scan.1],
            |row| row.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        let mut backlog = false;
        let failure = match read {
            Ok((selected, page)) if selected.session == scan.0 => {
                let full = page.page_full;
                let kept = tx.savepoint()?;
                if retain_mailbox_jobs_on(&kept, &selected, page, now_ms).is_ok() {
                    kept.commit()?;
                    backlog = full;
                    None
                } else {
                    // Dropping the savepoint rolls back rows, jobs and cursor.
                    Some("page_not_retained")
                }
            }
            _ => Some("source_unavailable"),
        };
        tx.execute(
            "UPDATE mailbox_observations SET failure=?3,
             succeeded_ms=CASE WHEN ?3 IS NULL THEN ?4 ELSE succeeded_ms END
             WHERE session_id=?1 AND attempted_ms=?2",
            params![scan.0, scan.1, failure, now_ms],
        )?;
        if backlog {
            // A full page means more mail is waiting: the next tick may read
            // again instead of waiting a whole minute per three originals.
            tx.execute(
                "UPDATE mailbox_observations SET attempted_ms=?2-60000
                 WHERE session_id=?1 AND attempted_ms=?2",
                params![scan.0, scan.1],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Admission (tomado): each pending job becomes exactly one request in its
    /// destination conversation, keyed by the job id. The request is the
    /// retained attributed original; admission starts no model and sends nothing.
    /// Re-running after a crash on either side of this commit is a no-op for
    /// jobs already taken.
    pub(crate) fn mailbox_admit(
        &self,
        human: i64,
        entry: SessionKey,
        now_ms: i64,
    ) -> Result<Vec<String>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let Ok((session, native)) = super::super::presentation::entry_on(&tx, human, entry) else {
            return Ok(vec![]);
        };
        // Taken and retired jobs keep deduplicating long after their payloads
        // are pruned at the mailbox (30 days); pending jobs are never pruned.
        tx.execute(
            "DELETE FROM distribution_jobs WHERE destination=?1 AND human_id=?2
             AND phase IN ('taken','retired') AND COALESCE(taken_ms,0)<?3",
            params![session, human, now_ms - JOB_RETENTION_MS],
        )?;
        if native.is_empty()
            || super::super::stopping::fenced_on(&tx, entry)?
            || super::super::maintenance_writer_held_on(&tx, entry)?
        {
            tx.commit()?;
            return Ok(vec![]);
        }
        let binding = super::super::presentation::entry_binding(&tx, human, entry, session)?;
        let epoch = super::super::stopping::admission_epoch_on(&tx, entry)?;
        let pending = {
            let mut q = tx.prepare(
                "SELECT j.id,j.message_id,m.binding,m.epoch,m.native,m.handling IS NULL
                 FROM distribution_jobs j
                 LEFT JOIN interaction_matrix_inbox m ON m.entry_session=j.destination
                   AND m.human_id=j.human_id AND m.message_id=j.message_id
                 WHERE j.destination=?1 AND j.human_id=?2 AND j.phase='pending'
                 ORDER BY j.rowid LIMIT 32",
            )?;
            q.query_map(params![session, human], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<bool>>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut taken = vec![];
        for (id, message, row_binding, row_epoch, row_native, unhandled) in pending {
            let phase = match (row_binding, row_epoch, row_native) {
                // The retained original is gone; nothing can be offered.
                (None, _, _) => "retired",
                (Some(b), Some(e), Some(n)) if b == binding && e == epoch && n == native => "taken",
                // The general conversation moved to a new native session after
                // retention. A never-offered original belongs to the
                // conversation, not to the replaced session: take it there.
                _ if unhandled == Some(true) => {
                    tx.execute(
                        "UPDATE interaction_matrix_inbox SET binding=?4,epoch=?5,native=?6
                         WHERE entry_session=?1 AND human_id=?2 AND message_id=?3 AND handling IS NULL",
                        params![session, human, message, binding, epoch, native],
                    )?;
                    "taken"
                }
                // The conversation already handled this original under an
                // earlier binding or admission epoch (a re-read after a Stop
                // made the job). It is not new mail: offering it again would
                // replay it, and waiting can never take it. Retire the job.
                _ if unhandled == Some(false) => "retired",
                _ => continue,
            };
            let changed = tx.execute(
                "UPDATE distribution_jobs SET phase=?2,taken_ms=?3,request=?4
                 WHERE id=?1 AND phase='pending'",
                params![id, phase, now_ms, format!("matrix-inbox:{message}")],
            )?;
            if changed == 1 && phase == "taken" {
                taken.push(id);
            }
        }
        tx.commit()?;
        Ok(taken)
    }

    /// The heartbeat's view of a source this observation already retained.
    /// It never reads the mailbox again: a healthy observation yields an empty
    /// page at the retained cursor, so earlier admitted originals stay offerable.
    pub(crate) fn mailbox_retained_read(
        &self,
        human: i64,
        entry: SessionKey,
        source: &crate::store::HeartbeatInboxSource,
    ) -> Result<(Selection, Page)> {
        let failure: Option<Option<String>> = {
            let conn = self.conn.lock().expect("store mutex poisoned");
            let (session, _) = super::super::presentation::entry_on(&conn, human, entry)
                .context(ReadFailure::OwnerSelectionUnavailable)?;
            conn.query_row(
                "SELECT failure FROM mailbox_observations WHERE session_id=?1 AND succeeded_ms IS NOT NULL",
                [session],
                |r| r.get(0),
            )
            .optional()?
        };
        match failure {
            None => return Err(ReadFailure::Unknown.into()),
            Some(Some(reason)) if reason == "page_not_retained" => {
                return Err(ReadFailure::LocalPageUnretained.into());
            }
            Some(Some(_)) => return Err(ReadFailure::AdapterUnavailable.into()),
            Some(None) => {}
        }
        let selected = self
            .matrix_inbox_selection(human, entry, source.source.clone(), &source.channel_id)
            .context(ReadFailure::OwnerSelectionUnavailable)?;
        let page = Page {
            schema: "daimon.matrix-inbox-page/v1".into(),
            source: selected.owner.clone(),
            channel_id: selected.channel.clone(),
            after: selected.after,
            next_cursor: selected.after,
            items: vec![],
            page_full: false,
            meaning: "Retained by the mailbox observation; no second source read".into(),
        };
        Ok((selected, page))
    }

    pub(crate) fn mailbox_observation_status(
        &self,
        human: i64,
        entry: SessionKey,
        now_ms: i64,
    ) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let Ok((session, _)) = super::super::presentation::entry_on(&conn, human, entry) else {
            // Without a general conversation nothing reads or takes mail.
            return Ok(json!({"state":"awaiting_conversation","pending":0,"untaken":0,"taken":0}));
        };
        let observed = conn
            .query_row(
                "SELECT attempted_ms,succeeded_ms,failure FROM mailbox_observations WHERE session_id=?",
                [session],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()?;
        let (pending, untaken, oldest, taken): (i64, i64, Option<i64>, i64) = conn.query_row(
            "SELECT count(*) FILTER (WHERE phase='pending'),
                    count(*) FILTER (WHERE phase='pending' AND COALESCE(created_ms,0)<=?3),
                    min(created_ms) FILTER (WHERE phase='pending'),
                    count(*) FILTER (WHERE phase='taken')
             FROM distribution_jobs WHERE destination=?1 AND human_id=?2",
            params![session, human, now_ms - UNTAKEN_ALERT_MS],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        let health = match &observed {
            None => "awaiting_first_check",
            Some((attempted, _, _)) if now_ms.saturating_sub(*attempted) > STOPPED_AFTER_MS => {
                "observation_stopped"
            }
            Some((_, _, Some(_))) => "source_unavailable",
            _ if untaken > 0 => "untaken",
            Some((_, Some(_), None)) => "healthy",
            Some(_) => "awaiting_observation",
        };
        Ok(
            json!({"state":health,"pending":pending,"untaken":untaken,"taken":taken,
            "oldest_pending_ms":oldest,
            "last_attempted_ms":observed.as_ref().map(|row|row.0),
            "last_succeeded_ms":observed.and_then(|row|row.1),
            "untaken_after_ms":UNTAKEN_ALERT_MS,"stopped_after_ms":STOPPED_AFTER_MS}),
        )
    }

    /// One alert per mail that stays untaken, through the existing Alerts
    /// outbox; it resolves once that mail is taken or retired. A notice
    /// changes nothing about the mail and starts no work.
    pub(crate) fn mailbox_alerts_prepare(
        &self,
        settings: &crate::config::GoalRecoveryAlerts,
        human: i64,
        entry: SessionKey,
        now_ms: i64,
    ) -> Result<usize> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let Ok((session, _)) = super::super::presentation::entry_on(&tx, human, entry) else {
            return Ok(0);
        };
        let jobs = {
            let mut q = tx.prepare(
                "SELECT id,phase,created_ms,opened FROM (
                   SELECT j.rowid AS row,j.id,j.phase,j.created_ms,
                     EXISTS(SELECT 1 FROM goal_recovery_alert_outbox o WHERE o.producer=?3
                       AND o.incident='mailbox-'||j.id AND o.revision=1) AS opened,
                     EXISTS(SELECT 1 FROM goal_recovery_alert_outbox o WHERE o.producer=?3
                       AND o.incident='mailbox-'||j.id AND o.revision=2) AS closed
                   FROM distribution_jobs j WHERE j.destination=?1 AND j.human_id=?2)
                 WHERE NOT closed AND ((phase='pending' AND COALESCE(created_ms,0)<=?4 AND NOT opened)
                   OR (phase<>'pending' AND opened))
                 ORDER BY row LIMIT 64",
            )?;
            q.query_map(
                params![
                    session,
                    human,
                    settings.producer_id,
                    now_ms - UNTAKEN_ALERT_MS
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, bool>(3)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let now = now_ms / 1000;
        let mut prepared = 0;
        for (id, phase, created, open) in jobs {
            let pending = phase == "pending";
            if pending == open {
                // Already open while pending, or never opened before resolution.
                continue;
            }
            let incident = format!("mailbox-{id}");
            let mut payload = json!({"schema":"daimon-alerts/v1","producer_id":settings.producer_id,
                "incident_id":incident,"operation_id":incident,"revision":1,
                "receiving_scope":settings.receiving_scope,"phase":"mailbox_distribution",
                "resource_ref":settings.resource_ref,"severity":"warning","problem_code":"dispatch_unresolved",
                "summary":"A message from another daimon reached this mailbox but has not been taken into the conversation for more than five minutes.",
                "action":"Check that the general conversation is not paused, stopped or held for maintenance. The message is kept; no reply or work was started.",
                "source_at":created.unwrap_or(now_ms) / 1000,"updated_at":now,
                "processing_state":"open","work_preserved":true});
            if !pending {
                payload["revision"] = json!(2);
                payload["processing_state"] = json!("resolved");
                payload["summary"] = json!(if phase == "taken" {
                    "The waiting message from another daimon has now been taken into the conversation."
                } else {
                    "The waiting message from another daimon was already handled earlier or is no longer retained here, so it is not taken again."
                });
                payload["action"] = json!("No action is needed. This notice started no work.");
            }
            prepared += tx.execute(
                "INSERT OR IGNORE INTO goal_recovery_alert_outbox VALUES(?1,?2,?3,?4,NULL)",
                params![
                    settings.producer_id,
                    incident,
                    payload["revision"].as_i64(),
                    payload.to_string()
                ],
            )?;
        }
        tx.commit()?;
        Ok(prepared)
    }

    /// Internal owner selection, not model-supplied channel or SDK credentials.
    pub(crate) fn matrix_inbox_selection(
        &self,
        human: i64,
        entry: SessionKey,
        owner: MatrixAuthor,
        channel: &str,
    ) -> Result<Selection> {
        author(&owner)?;
        anyhow::ensure!(
            !channel.is_empty() && channel.len() <= 128,
            "Select one bounded inbox channel"
        );
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, native) = super::super::presentation::entry_on(&conn, human, entry)?;
        let mut selected = Selection {
            human,
            entry,
            session,
            binding: super::super::presentation::entry_binding(&conn, human, entry, session)?,
            epoch: super::super::stopping::admission_epoch_on(&conn, entry)?,
            native,
            owner,
            channel: channel.into(),
            after: 0,
        };
        anyhow::ensure!(current(&conn, &selected)?, "Inbox owner unavailable");
        let (count,bytes):(i64,i64)=conn.query_row("SELECT count(*),COALESCE(sum(length(CAST(doc AS BLOB))),0) FROM interaction_matrix_inbox WHERE entry_session=?1",[session],|r|Ok((r.get(0)?,r.get(1)?)))?;
        anyhow::ensure!(
            count < 256 && bytes < 4 * 1024 * 1024,
            "Inbox source capacity reached; no new source read"
        );
        selected.after = cursor(&conn, &selected)?;
        Ok(selected)
    }
    /// One SQLite transaction owns immutable events and cursor. A failed page,
    /// changed owner, capacity failure or conflicting identity advances neither.
    pub(crate) fn matrix_inbox_retain(&self, selected: &Selection, page: Page) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let value = retain_on(&tx, selected, page)?;
        tx.commit()?;
        Ok(value)
    }

    /// The owner-requested inbox read. With mailbox distribution enabled its
    /// new originals get the same jobs the observation would have created.
    pub(crate) fn matrix_inbox_retain_distributed(
        &self,
        selected: &Selection,
        page: Page,
        distribute: bool,
        now_ms: i64,
    ) -> Result<Value> {
        if !distribute {
            return self.matrix_inbox_retain(selected, page);
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let value = retain_mailbox_jobs_on(&tx, selected, page, now_ms)?;
        tx.commit()?;
        Ok(value)
    }
}

/// Retain a page and one distribution job per new mailbox original. The job
/// id is derived from (sender being, message id, effect, destination), so a
/// re-read page, a sender retry or a second reader never makes a second job.
fn retain_mailbox_jobs_on(
    conn: &Connection,
    selection: &Selection,
    page: Page,
    now_ms: i64,
) -> Result<Value> {
    let mut jobs = Vec::new();
    for item in &page.items {
        // Own copies are not mail to take; unreadable payloads stay visible
        // through the existing retained source without a distribution job.
        if !item.mailbox || item.state != "available" || item.author == selection.owner {
            continue;
        }
        // An original this conversation already handled is not new mail. A
        // re-read from an earlier cursor (a Stop starts a new admission epoch
        // and so a new cursor) must not turn it into a job again.
        if conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_matrix_inbox WHERE entry_session=?1
               AND human_id=?2 AND message_id=?3 AND handling IS NOT NULL)",
            params![selection.session, selection.human, item.message_id],
            |row| row.get::<_, bool>(0),
        )? {
            continue;
        }
        // Sender identity is invariant across embodiments. A reply is an
        // independent effect; its original remains in the authenticated page.
        let effect = if item.response_context["in_reply_to"].is_string() {
            "reply"
        } else {
            "peer_mail"
        };
        let fingerprint = json!([
            item.author.being_ref,
            item.message_id,
            effect,
            selection.session
        ]);
        jobs.push((
            Uuid::new_v5(&Uuid::NAMESPACE_OID, fingerprint.to_string().as_bytes()),
            item.author.being_ref.clone(),
            item.message_id.clone(),
            item.message_hash.clone(),
            effect,
        ));
    }
    let retained = retain_on(conn, selection, page)?;
    for (id, sender, message, hash, effect) in jobs {
        conn.execute(
            "INSERT OR IGNORE INTO distribution_jobs
             (id,sender,message_id,message_hash,effect,destination,human_id,created_at,created_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                id.to_string(),
                sender,
                message,
                hash,
                effect,
                selection.session,
                selection.human,
                now_string(),
                now_ms
            ],
        )?;
    }
    Ok(retained)
}

pub(in crate::store) fn retain_on(
    conn: &Connection,
    selected: &Selection,
    page: Page,
) -> Result<Value> {
    anyhow::ensure!(
        page.schema == "daimon.matrix-inbox-page/v1"
            && page.source == selected.owner
            && page.channel_id == selected.channel
            && page.after == selected.after
            && page.items.len() <= 3
            && page.page_full == (page.items.len() == 3)
            && page.meaning.len() <= 256,
        "Inbox page differs from selected owner/channel/cursor"
    );
    let mut sequence = page.after;
    for item in &page.items {
        author(&item.author)?;
        anyhow::ensure!(
            item.inbox_sequence > sequence
                && item.inbox_sequence <= 9_007_199_254_740_991
                && canonical_uuid(&item.message_id)
                && hash(&item.message_hash)
                && canonical_uuid(&item.thread_id)
                && ((item.state == "available"
                    && item
                        .text
                        .as_ref()
                        .is_some_and(|t| !t.trim().is_empty() && t.len() <= 16384))
                    || (item.state == "unsupported_payload" && item.text.is_none()))
                && serde_json::to_vec(item)?.len() <= 65536,
            "Invalid bounded native inbox event"
        );
        sequence = item.inbox_sequence;
    }
    anyhow::ensure!(
        page.next_cursor == sequence,
        "Inbox page cursor omits retained events"
    );
    anyhow::ensure!(
        current(conn, selected)?,
        "Inbox entry retired during source read"
    );
    let prior = cursor(conn, selected)?;
    anyhow::ensure!(
        prior == page.after || prior == page.next_cursor,
        "Inbox cursor changed; inspect current selection"
    );
    for item in &page.items {
        let doc = serde_json::to_string(item)?;
        let previous:Option<String>=conn.query_row("SELECT doc FROM interaction_matrix_inbox WHERE entry_session=?1 AND human_id=?2 AND message_id=?3",params![selected.session,selected.human,item.message_id],|r|r.get(0)).optional()?;
        if let Some(previous) = previous {
            let previous: Item = serde_json::from_str(&previous)?;
            anyhow::ensure!(
                identity(&previous)? == identity(item)?,
                "Native inbox identity changed"
            );
            continue;
        }
        anyhow::ensure!(
            prior == page.after,
            "Retried page contains an unretained event"
        );
        let (count,bytes):(i64,i64)=conn.query_row("SELECT count(*),COALESCE(sum(length(CAST(doc AS BLOB))),0) FROM interaction_matrix_inbox WHERE entry_session=?1",[selected.session],|r|Ok((r.get(0)?,r.get(1)?)))?;
        anyhow::ensure!(
            count < 256 && bytes + doc.len() as i64 <= 4 * 1024 * 1024,
            "Inbox source capacity reached; native originals and cursor preserved"
        );
        conn.execute("INSERT INTO interaction_matrix_inbox(entry_session,human_id,message_id,binding,epoch,native,channel,owner,doc,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",params![selected.session,selected.human,item.message_id,selected.binding,selected.epoch,selected.native,selected.channel,serde_json::to_string(&selected.owner)?,doc,now_string()])?;
    }
    conn.execute("INSERT INTO bot_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![key(selected),page.next_cursor.to_string()])?;
    let mut items = vec![];
    for item in &page.items {
        let source = super::super::presentation::source_on(
            conn,
            selected.human,
            selected.entry,
            &format!("matrix-inbox:{}", item.message_id),
        )?
        .context("Retained inbox source missing")?;
        items.push(json!({"source":source["id"],"revision":source["revision"],"current":source["current"],"payload_state":source["payload_state"]}));
    }
    Ok(
        json!({"schema":"daimon.matrix-inbox-retained/v1","after":page.after,"next_cursor":page.next_cursor,"items":items,"page_full":page.page_full,"model_started":false,"peer_reply_sent":false}),
    )
}

pub(in crate::store) fn source_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    id: &str,
) -> Result<Option<Value>> {
    anyhow::ensure!(canonical_uuid(id), "Canonical native inbox source required");
    let (session, native) = super::super::presentation::entry_on(conn, human, entry)?;
    let row:Option<(String,String,String,String,String)>=conn.query_row("SELECT doc,binding,epoch,native,created_at FROM interaction_matrix_inbox WHERE entry_session=?1 AND human_id=?2 AND message_id=?3",params![session,human,id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?;
    let Some((raw, binding, epoch, original, observed)) = row else {
        return Ok(None);
    };
    let item: Item = serde_json::from_str(&raw)?;
    let current = native == original
        && binding == super::super::presentation::entry_binding(conn, human, entry, session)?
        && epoch == super::super::stopping::admission_epoch_on(conn, entry)?
        && !super::super::stopping::fenced_on(conn, entry)?
        && !super::super::maintenance_writer_held_on(conn, entry)?;
    Ok(Some(
        json!({"id":format!("matrix-inbox:{id}"),"kind":"matrix_inbox","text":item.text.unwrap_or_default(),"payload_state":item.state,"source_author":item.author,"matrix_message_hash":item.message_hash,"thread_id":item.thread_id,"destination":item.destination,"response_context":item.response_context,"coordination":item.coordination,"current":current,"native_binding_current":current,"completed":Value::Null,"observed_at":observed,"verification":"Owner host reports a native SDK-authenticated source; raw peer text is not human speech, receiving execution approval or a response receipt"}),
    ))
}

/// Seed the consumer cursor of a newly selected inbox owner, before its first
/// read. An owner-selected successor (heartbeat rebind-inbox) uses this to
/// start from an exact native sequence; an existing cursor is never rebased.
pub(in crate::store) fn seed_cursor_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    owner: &MatrixAuthor,
    channel: &str,
    after: u64,
) -> Result<()> {
    author(owner)?;
    let (session, native) = super::super::presentation::entry_on(conn, human, entry)?;
    let selected = Selection {
        human,
        entry,
        session,
        binding: super::super::presentation::entry_binding(conn, human, entry, session)?,
        epoch: super::super::stopping::admission_epoch_on(conn, entry)?,
        native,
        owner: owner.clone(),
        channel: channel.into(),
        after,
    };
    anyhow::ensure!(current(conn, &selected)?, "Inbox owner unavailable");
    let prior: Option<String> = conn
        .query_row(
            "SELECT value FROM bot_state WHERE key=?1",
            [key(&selected)],
            |r| r.get(0),
        )
        .optional()?;
    match prior {
        Some(prior) => anyhow::ensure!(
            prior.parse::<u64>()? == after,
            "The selected inbox owner already has a different cursor; it is never rebased"
        ),
        None => {
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES(?1,?2)",
                params![key(&selected), after.to_string()],
            )?;
        }
    }
    Ok(())
}

pub(in crate::store) fn offers_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    selected: &crate::store::HeartbeatInboxSource,
    seen: &std::collections::BTreeMap<String, String>,
    excluded: &[String],
) -> Result<Vec<crate::store::heartbeat::producer::Offer>> {
    let (session, native) = super::super::presentation::entry_on(conn, human, entry)?;
    let binding = super::super::presentation::entry_binding(conn, human, entry, session)?;
    let epoch = super::super::stopping::admission_epoch_on(conn, entry)?;
    let mut query=conn.prepare("SELECT m.message_id FROM interaction_matrix_inbox m WHERE m.entry_session=?1 AND m.human_id=?2 AND m.binding=?3 AND m.epoch=?4 AND m.native=?5 AND m.owner=?6 AND m.channel=?7 AND NOT EXISTS(SELECT 1 FROM json_each(?8) x WHERE x.key='matrix-inbox:'||m.message_id) AND NOT EXISTS(SELECT 1 FROM interaction_matrix_results r WHERE r.message_id=m.message_id AND r.human_id=m.human_id) AND NOT EXISTS(SELECT 1 FROM distribution_jobs j WHERE j.destination=m.entry_session AND j.human_id=m.human_id AND j.message_id=m.message_id AND j.phase='pending') AND NOT(json_extract(m.doc,'$.author.being_ref')=?9 AND json_extract(m.doc,'$.author.embodiment_id')=?10) AND NOT EXISTS(SELECT 1 FROM json_each(?11) e WHERE e.value=m.message_id) ORDER BY m.rowid LIMIT 16")?;
    let ids = query
        .query_map(
            params![
                session,
                human,
                binding,
                epoch,
                native,
                serde_json::to_string(&selected.source)?,
                selected.channel_id,
                serde_json::to_string(seen)?,
                selected.source.being_ref,
                selected.source.embodiment_id,
                serde_json::to_string(excluded)?
            ],
            |r| r.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut offers = vec![];
    for id in ids {
        let key = format!("matrix-inbox:{id}");
        let source = super::super::presentation::source_on(conn, human, entry, &key)?
            .context("Native inbox source unavailable")?;
        anyhow::ensure!(source["current"] == true, "Native inbox source retired");
        let unavailable = source["payload_state"] == "unsupported_payload";
        offers.push(crate::store::heartbeat::producer::Offer {key:key.clone(),revision:source["revision"].as_str().context("Native inbox source revision")?.into(),evidence:json!({"source":key,"revision":source["revision"],"author":source["source_author"],"message_hash":source["matrix_message_hash"],"payload_state":source["payload_state"],"text_characters":source["text_characters"],"reason":"matrix_original_available","completed":Value::Null,"source_complete":unavailable,"reader":if unavailable {Value::Null}else{json!({"operation":"conversation_part","arguments":{"source":key,"revision":source["revision"],"offset":0}})},"meaning":"Raw SDK-authenticated peer original, not human speech or execution authority; batch review is not a response or completion"})});
    }
    Ok(offers)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn setup() -> (tempfile::NamedTempFile, Store, SessionKey, MatrixAuthor) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store =
            Store::open(file.path(), &[100, 101], &crate::store::tests::defaults()).unwrap();
        let entry = SessionKey::new(100, Some(1));
        store
            .ensure_session(entry, 100, &crate::store::tests::defaults())
            .unwrap();
        store
            .set_session_codex_thread(entry, "entry-native")
            .unwrap();
        (
            file,
            store,
            entry,
            MatrixAuthor {
                being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
                embodiment_id: "embodiment:source".into(),
            },
        )
    }
    fn item(sequence: u64) -> Value {
        json!({"inbox_sequence":sequence,"message_id":Uuid::now_v7().to_string(),"message_hash":"a".repeat(64),"author":{"being_ref":format!("dm:being:v1:{}","B".repeat(43)),"embodiment_id":"embodiment:peer"},"thread_id":Uuid::now_v7().to_string(),"destination":null,"response_context":null,"coordination":null,"text":"Native peer α; not a human instruction.","state":"available"})
    }
    fn page(s: &Selection, items: Vec<Value>) -> Page {
        serde_json::from_value(json!({"schema":"daimon.matrix-inbox-page/v1","source":s.owner,"channel_id":s.channel,"after":s.after,"next_cursor":items.last().and_then(|i|i["inbox_sequence"].as_u64()).unwrap_or(s.after),"page_full":items.len()==3,"items":items,"meaning":"Authenticated fixture source; not execution authority"})).unwrap()
    }
    #[test]
    fn inbox_page_is_atomic_immutable_restart_safe_and_exactly_readable() {
        let (file, store, entry, owner) = setup();
        let s = store
            .matrix_inbox_selection(100, entry, owner.clone(), "tribe")
            .unwrap();
        let first = item(1);
        let second = item(2);
        let retained = store
            .matrix_inbox_retain(&s, page(&s, vec![first.clone(), second.clone()]))
            .unwrap();
        assert_eq!(retained["next_cursor"], 2);
        assert_eq!(
            store
                .matrix_inbox_retain(&s, page(&s, vec![first.clone(), second.clone()]))
                .unwrap(),
            retained
        );
        let id = retained["items"][0]["source"].as_str().unwrap();
        let revision = retained["items"][0]["revision"].as_str().unwrap();
        let part = store
            .interaction_presentation_part(100, entry, id, revision, 0)
            .unwrap();
        assert_eq!(part["text"], first["text"]);
        assert_eq!(part["kind"], "matrix_inbox");
        assert_eq!(part["completed"], Value::Null);
        assert!(
            store
                .interaction_presentation_part(101, entry, id, revision, 0)
                .is_err()
        );
        drop(store); // Exercise a real owner exit before the supported reopen.
        let reopened =
            Store::open(file.path(), &[100, 101], &crate::store::tests::defaults()).unwrap();
        let next = reopened
            .matrix_inbox_selection(100, entry, owner.clone(), "tribe")
            .unwrap();
        assert_eq!(next.after, 2);
        // A new first item must roll back if a later identity conflicts.
        let third = item(3);
        let mut changed = first.clone();
        changed["inbox_sequence"] = json!(4);
        changed["text"] = json!("Changed bytes under the same native event");
        assert!(
            reopened
                .matrix_inbox_retain(&next, page(&next, vec![third, changed]))
                .is_err()
        );
        assert_eq!(
            reopened
                .matrix_inbox_selection(100, entry, owner.clone(), "tribe")
                .unwrap()
                .after,
            2
        );
        assert_eq!(
            reopened
                .conn
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM interaction_matrix_inbox", [], |r| r
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            2
        );
    }
    #[test]
    fn inbox_manual_read_survives_heartbeat_pause_but_not_entry_rebinding() {
        let (_file, store, entry, owner) = setup();
        store
            .heartbeat_control(100, entry, crate::store::HeartbeatCommand::Pause)
            .unwrap();
        let s = store
            .matrix_inbox_selection(100, entry, owner.clone(), "tribe")
            .unwrap();
        store
            .matrix_inbox_retain(&s, page(&s, vec![item(1)]))
            .unwrap();
        let selected = store
            .matrix_inbox_selection(100, entry, owner.clone(), "tribe")
            .unwrap();
        store
            .set_session_codex_thread(entry, "replacement-native")
            .unwrap();
        assert!(
            store
                .matrix_inbox_retain(&selected, page(&selected, vec![item(2)]))
                .is_err()
        );
        assert_eq!(
            store
                .matrix_inbox_selection(100, entry, owner, "tribe")
                .unwrap()
                .after,
            0
        );
        assert_eq!(
            store
                .conn
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM interaction_matrix_inbox", [], |r| r
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            1
        );
    }
    #[test]
    fn unsupported_payload_retains_native_identity_and_explicit_unavailability() {
        let (_file, store, entry, owner) = setup();
        let s = store
            .matrix_inbox_selection(100, entry, owner, "tribe")
            .unwrap();
        let mut unknown = item(1);
        unknown["text"] = Value::Null;
        unknown["state"] = json!("unsupported_payload");
        let saved = store
            .matrix_inbox_retain(&s, page(&s, vec![unknown.clone()]))
            .unwrap();
        assert_eq!(saved["next_cursor"], 1);
        assert_eq!(saved["items"][0]["payload_state"], "unsupported_payload");
        assert_eq!(
            saved["items"][0]["source"],
            format!("matrix-inbox:{}", unknown["message_id"].as_str().unwrap())
        );
        assert_eq!(
            store
                .conn
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM interaction_matrix_inbox", [], |r| r
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            1
        );
    }

    #[test]
    fn inbox_capacity_refuses_whole_page_and_keeps_original_cursor() {
        let (_file, store, entry, owner) = setup();
        for n in 0..85 {
            let s = store
                .matrix_inbox_selection(100, entry, owner.clone(), "tribe")
                .unwrap();
            store
                .matrix_inbox_retain(&s, page(&s, (1..=3).map(|i| item(n * 3 + i)).collect()))
                .unwrap();
        }
        let s = store
            .matrix_inbox_selection(100, entry, owner.clone(), "tribe")
            .unwrap();
        assert_eq!(s.after, 255);
        assert!(
            store
                .matrix_inbox_retain(&s, page(&s, vec![item(256), item(257)]))
                .is_err()
        );
        assert_eq!(
            store
                .matrix_inbox_selection(100, entry, owner, "tribe")
                .unwrap()
                .after,
            255
        );
        assert_eq!(
            store
                .conn
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM interaction_matrix_inbox", [], |r| r
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            255
        );
    }
}

#[cfg(test)]
mod mailbox_tests {
    use super::*;

    struct Fixture {
        file: tempfile::NamedTempFile,
        entry: SessionKey,
        owner: MatrixAuthor,
    }

    impl Fixture {
        fn new() -> (Self, Store) {
            let file = tempfile::NamedTempFile::new().unwrap();
            let store = Store::open(file.path(), &[100], &crate::store::tests::defaults()).unwrap();
            let entry = SessionKey::new(100, Some(7));
            store
                .ensure_session(entry, 100, &crate::store::tests::defaults())
                .unwrap();
            store
                .set_session_codex_thread(entry, "entry-native")
                .unwrap();
            let owner = MatrixAuthor {
                being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
                embodiment_id: "embodiment:receiver".into(),
            };
            (Self { file, entry, owner }, store)
        }

        /// A process restart: the same database, a new store instance.
        fn reopen(&self) -> Store {
            Store::open(self.file.path(), &[100], &crate::store::tests::defaults()).unwrap()
        }

        fn selection(&self, store: &Store) -> Selection {
            store
                .matrix_inbox_selection(100, self.entry, self.owner.clone(), "tribe")
                .unwrap()
        }

        /// One signed mailbox original; its content is fixed by its id.
        fn mail(sequence: u64, message: &str) -> Value {
            json!({"inbox_sequence":sequence,"message_id":message,"message_hash":"b".repeat(64),
                "author":{"being_ref":format!("dm:being:v1:{}", "B".repeat(43)),
                          "embodiment_id":"embodiment:sender"},
                "thread_id":message,"destination":null,"response_context":null,
                "coordination":null,"text":"Peer content","state":"available","mailbox":true})
        }

        fn page(&self, after: u64, items: Vec<Value>) -> Page {
            let next = items
                .last()
                .map(|i| i["inbox_sequence"].clone())
                .unwrap_or(json!(after));
            serde_json::from_value(json!({
                "schema":"daimon.matrix-inbox-page/v1","source":self.owner,
                "channel_id":"tribe","after":after,"next_cursor":next,
                "page_full":items.len()==3,"items":items,
                "meaning":"Synthetic authenticated mailbox page"
            }))
            .unwrap()
        }

        fn observe(&self, store: &Store, at: i64, page: Page) {
            let scan = store
                .mailbox_observation_begin(100, self.entry, at)
                .unwrap()
                .expect("one read per minute is due");
            store
                .mailbox_observation_finish(scan, Ok((self.selection(store), page)), at + 1)
                .unwrap();
        }

        fn offers(&self, store: &Store) -> Vec<String> {
            let conn = store.conn.lock().unwrap();
            offers_on(
                &conn,
                100,
                self.entry,
                &crate::store::HeartbeatInboxSource {
                    source: self.owner.clone(),
                    channel_id: "tribe".into(),
                },
                &Default::default(),
                &[],
            )
            .unwrap()
            .into_iter()
            .map(|offer| offer.key)
            .collect()
        }
    }

    fn jobs(store: &Store) -> Vec<(String, String, Option<String>)> {
        let conn = store.conn.lock().unwrap();
        let mut q = conn
            .prepare("SELECT message_id,phase,request FROM distribution_jobs ORDER BY rowid")
            .unwrap();
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    }

    fn model_work(store: &Store) -> i64 {
        store
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM turns", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn a_mail_becomes_exactly_one_request_across_restarts_on_both_sides_of_admission() {
        let (fixture, store) = Fixture::new();
        let message = Uuid::now_v7().to_string();

        // Crash after the mailbox served the page but before Gateway retained
        // it: nothing is kept, the cursor stays and the next read repeats it.
        assert!(
            store
                .mailbox_observation_begin(100, fixture.entry, 60_000)
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .mailbox_observation_begin(100, fixture.entry, 119_999)
                .unwrap()
                .is_none(),
            "At most one read per minute"
        );
        drop(store);
        let store = fixture.reopen();
        assert_eq!(fixture.selection(&store).after, 0);
        assert!(jobs(&store).is_empty());

        // A failure while recording the job rolls back the whole page.
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER refuse_job BEFORE INSERT ON distribution_jobs BEGIN
                 SELECT RAISE(ABORT, 'fixture failure after inbox retention'); END;",
            )
            .unwrap();
        fixture.observe(
            &store,
            120_000,
            fixture.page(0, vec![Fixture::mail(1, &message)]),
        );
        assert_eq!(fixture.selection(&store).after, 0);
        assert_eq!(
            store
                .mailbox_observation_status(100, fixture.entry, 120_002)
                .unwrap()["state"],
            "source_unavailable"
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER refuse_job")
            .unwrap();
        fixture.observe(
            &store,
            180_000,
            fixture.page(0, vec![Fixture::mail(1, &message)]),
        );
        assert_eq!(
            jobs(&store),
            vec![(message.clone(), "pending".into(), None)]
        );
        assert!(
            fixture.offers(&store).is_empty(),
            "An untaken job is not yet a request to the conversation"
        );

        // Crash after retention, before admission: the job survives and a
        // sender retry at a later sequence is still the same single job.
        drop(store);
        let store = fixture.reopen();
        assert_eq!(fixture.selection(&store).after, 1);
        fixture.observe(
            &store,
            240_000,
            fixture.page(1, vec![Fixture::mail(2, &message)]),
        );
        assert_eq!(jobs(&store).len(), 1);

        let taken = store.mailbox_admit(100, fixture.entry, 240_010).unwrap();
        assert_eq!(taken.len(), 1);
        // Crash after admission: repeating it takes nothing again.
        drop(store);
        let store = fixture.reopen();
        assert!(
            store
                .mailbox_admit(100, fixture.entry, 300_000)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            jobs(&store),
            vec![(
                message.clone(),
                "taken".into(),
                Some(format!("matrix-inbox:{message}"))
            )]
        );
        assert_eq!(
            fixture.offers(&store),
            vec![format!("matrix-inbox:{message}")]
        );
        let status = store
            .mailbox_observation_status(100, fixture.entry, 300_000)
            .unwrap();
        assert_eq!(
            (
                status["state"].as_str(),
                status["pending"].as_i64(),
                status["taken"].as_i64()
            ),
            (Some("healthy"), Some(0), Some(1))
        );
        assert_eq!(
            model_work(&store),
            0,
            "Reading and admission start no model"
        );
    }

    #[test]
    fn retained_originals_keep_the_operator_projection_exactly() {
        let mut group = Fixture::mail(1, &Uuid::now_v7().to_string());
        group.as_object_mut().unwrap().remove("mailbox");
        let item: Item = serde_json::from_value(group.clone()).unwrap();
        assert_eq!(serde_json::to_value(&item).unwrap(), group);
        let mail = Fixture::mail(2, &Uuid::now_v7().to_string());
        let item: Item = serde_json::from_value(mail.clone()).unwrap();
        assert_eq!(serde_json::to_value(&item).unwrap(), mail);
    }

    #[test]
    fn empty_reads_and_own_copies_create_no_job_or_model_work() {
        let (fixture, store) = Fixture::new();
        fixture.observe(&store, 60_000, fixture.page(0, vec![]));
        let mut own = Fixture::mail(1, &Uuid::now_v7().to_string());
        own["author"] = serde_json::to_value(&fixture.owner).unwrap();
        let mut legacy = Fixture::mail(2, &Uuid::now_v7().to_string());
        legacy.as_object_mut().unwrap().remove("mailbox");
        fixture.observe(&store, 120_000, fixture.page(0, vec![own, legacy]));
        assert!(jobs(&store).is_empty());
        assert!(
            store
                .mailbox_admit(100, fixture.entry, 120_010)
                .unwrap()
                .is_empty()
        );
        assert_eq!(model_work(&store), 0);
        let status = store
            .mailbox_observation_status(100, fixture.entry, 120_010)
            .unwrap();
        assert_eq!(status["state"], "healthy");
        assert_eq!(status["pending"], 0);
    }

    #[test]
    fn untaken_mail_raises_one_alert_that_resolves_when_it_is_taken() {
        let (fixture, store) = Fixture::new();
        let message = Uuid::now_v7().to_string();
        fixture.observe(
            &store,
            60_000,
            fixture.page(0, vec![Fixture::mail(1, &message)]),
        );
        // A maintenance writer hold keeps the conversation from taking mail.
        let hold = format!(
            "native_writer_hold:{}:{}",
            fixture.entry.chat_id, fixture.entry.thread_id
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute("INSERT INTO bot_state(key,value) VALUES(?1,'{}')", [&hold])
            .unwrap();
        assert!(
            store
                .mailbox_admit(100, fixture.entry, 70_000)
                .unwrap()
                .is_empty()
        );
        let settings = crate::config::GoalRecoveryAlerts {
            command: vec!["/bin/true".into()],
            human_id: 100,
            producer_id: "gateway".into(),
            receiving_scope: "receiver".into(),
            resource_ref: "general-conversation".into(),
            after_seconds: 600,
        };
        let early = 60_001 + UNTAKEN_ALERT_MS - 1;
        assert_eq!(
            store
                .mailbox_alerts_prepare(&settings, 100, fixture.entry, early)
                .unwrap(),
            0
        );
        let late = 60_001 + UNTAKEN_ALERT_MS;
        let status = store
            .mailbox_observation_status(100, fixture.entry, late)
            .unwrap();
        assert_eq!(status["untaken"], 1);
        assert_eq!(
            store
                .mailbox_alerts_prepare(&settings, 100, fixture.entry, late)
                .unwrap(),
            1
        );
        assert_eq!(
            store
                .mailbox_alerts_prepare(&settings, 100, fixture.entry, late + 60_000)
                .unwrap(),
            0,
            "One alert per untaken mail"
        );
        let due = store.goal_recovery_alerts_due(&settings).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0]["phase"], "mailbox_distribution");
        assert_eq!(due[0]["processing_state"], "open");
        assert_eq!(due[0]["problem_code"], "dispatch_unresolved");
        assert!(
            !due[0].to_string().contains(&message),
            "No internal identifiers"
        );
        store
            .goal_recovery_alert_accepted(
                &due[0],
                &json!({"schema":"daimon-alerts/v1",
                "incident_id":due[0]["incident_id"],"producer_id":"gateway","revision":1}),
            )
            .unwrap();

        store
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM bot_state WHERE key=?1", [&hold])
            .unwrap();
        assert_eq!(
            store
                .mailbox_admit(100, fixture.entry, late + 1)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            store
                .mailbox_alerts_prepare(&settings, 100, fixture.entry, late + 2)
                .unwrap(),
            1
        );
        assert_eq!(
            store
                .mailbox_alerts_prepare(&settings, 100, fixture.entry, late + 3)
                .unwrap(),
            0
        );
        let due = store.goal_recovery_alerts_due(&settings).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0]["revision"], 2);
        assert_eq!(due[0]["processing_state"], "resolved");
        assert_eq!(model_work(&store), 0);
    }

    #[test]
    fn untaken_mail_follows_the_general_conversation_to_its_new_native_session() {
        let (fixture, store) = Fixture::new();
        let message = Uuid::now_v7().to_string();
        fixture.observe(
            &store,
            60_000,
            fixture.page(0, vec![Fixture::mail(1, &message)]),
        );
        store
            .set_session_codex_thread(fixture.entry, "replacement-native")
            .unwrap();
        assert_eq!(
            store
                .mailbox_admit(100, fixture.entry, 70_000)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            fixture.offers(&store),
            vec![format!("matrix-inbox:{message}")]
        );
    }

    #[test]
    fn an_original_already_handled_is_not_mail_again_after_a_new_admission_epoch() {
        let (fixture, store) = Fixture::new();
        let message = Uuid::now_v7().to_string();
        // Retained and handled by the conversation before mailbox distribution.
        let selected = fixture.selection(&store);
        store
            .matrix_inbox_retain(&selected, fixture.page(0, vec![Fixture::mail(1, &message)]))
            .unwrap();
        let other = Uuid::now_v7().to_string();
        let handled = |id: &str| {
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE interaction_matrix_inbox SET handling='{\"phase\":\"no_reply\"}'
                     WHERE message_id=?1",
                    [id],
                )
                .unwrap();
        };
        handled(&message);
        // A Stop starts a new admission epoch, and so a new cursor: the next
        // observation reads the mailbox again from its start.
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO bot_state(key,value) VALUES('stop_admission_epoch:100','later-epoch')",
                [],
            )
            .unwrap();
        assert_eq!(fixture.selection(&store).after, 0);
        fixture.observe(
            &store,
            60_000,
            fixture.page(0, vec![Fixture::mail(1, &message)]),
        );
        assert!(
            jobs(&store).is_empty(),
            "A handled original is not new mail"
        );
        assert_eq!(fixture.selection(&store).after, 1);

        // A job a re-read already made for a handled original retires instead
        // of staying untaken forever; it is never offered again.
        store
            .matrix_inbox_retain(
                &fixture.selection(&store),
                fixture.page(1, vec![Fixture::mail(2, &other)]),
            )
            .unwrap();
        handled(&other);
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO bot_state(key,value) VALUES('stop_admission_epoch:100','third-epoch')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [],
            )
            .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO distribution_jobs(id,sender,message_id,message_hash,effect,destination,
                   human_id,created_at,created_ms)
                 SELECT 'job-handled',json_extract(doc,'$.author.being_ref'),message_id,'h',
                   'peer_mail',entry_session,human_id,'t',0
                 FROM interaction_matrix_inbox WHERE message_id=?1",
                [&other],
            )
            .unwrap();
        assert_eq!(
            store
                .mailbox_observation_status(100, fixture.entry, UNTAKEN_ALERT_MS + 1)
                .unwrap()["untaken"],
            1
        );
        assert!(
            store
                .mailbox_admit(100, fixture.entry, 70_000)
                .unwrap()
                .is_empty(),
            "Nothing is taken or offered again"
        );
        let rows = jobs(&store);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].0.as_str(), rows[0].1.as_str()),
            (other.as_str(), "retired")
        );
        assert!(fixture.offers(&store).is_empty());
        assert_eq!(model_work(&store), 0);
    }

    #[test]
    fn a_full_page_lets_the_next_tick_continue_the_backlog() {
        let (fixture, store) = Fixture::new();
        let mails = (1..=3)
            .map(|n| Fixture::mail(n, &Uuid::now_v7().to_string()))
            .collect();
        fixture.observe(&store, 60_000, fixture.page(0, mails));
        assert_eq!(jobs(&store).len(), 3);
        assert!(
            store
                .mailbox_observation_begin(100, fixture.entry, 60_030)
                .unwrap()
                .is_some(),
            "A full page is followed by another read on the next tick"
        );
        fixture.observe(&store, 120_030, fixture.page(3, vec![]));
        assert!(
            store
                .mailbox_observation_begin(100, fixture.entry, 120_060)
                .unwrap()
                .is_none(),
            "An empty page waits for the next minute"
        );
    }

    #[test]
    fn a_stopped_reader_is_reported_without_touching_pending_mail() {
        let (fixture, store) = Fixture::new();
        assert_eq!(
            store
                .mailbox_observation_status(100, fixture.entry, 0)
                .unwrap()["state"],
            "awaiting_first_check"
        );
        fixture.observe(
            &store,
            60_000,
            fixture.page(0, vec![Fixture::mail(1, &Uuid::now_v7().to_string())]),
        );
        let view = store
            .mailbox_observation_status(100, fixture.entry, 60_000 + STOPPED_AFTER_MS + 1)
            .unwrap();
        assert_eq!(view["state"], "observation_stopped");
        assert_eq!(view["pending"], 1);
    }

    #[test]
    fn unreleased_foreign_keys_are_removed_so_compaction_keeps_working() {
        let (fixture, store) = Fixture::new();
        let message = Uuid::now_v7().to_string();
        fixture.observe(
            &store,
            60_000,
            fixture.page(0, vec![Fixture::mail(1, &message)]),
        );
        {
            let mut conn = store.conn.lock().unwrap();
            conn.execute_batch(
                "ALTER TABLE distribution_jobs RENAME TO old_jobs;
                 CREATE TABLE distribution_jobs(
                   id TEXT PRIMARY KEY, sender TEXT NOT NULL, message_id TEXT NOT NULL,
                   message_hash TEXT NOT NULL, effect TEXT NOT NULL, destination INTEGER NOT NULL,
                   human_id INTEGER NOT NULL, phase TEXT NOT NULL DEFAULT 'pending',
                   created_at TEXT NOT NULL,
                   UNIQUE(sender,message_id,effect,destination),
                   FOREIGN KEY(destination,human_id,message_id)
                     REFERENCES interaction_matrix_inbox(entry_session,human_id,message_id));
                 INSERT INTO distribution_jobs(id,sender,message_id,message_hash,effect,destination,human_id,phase,created_at)
                   SELECT id,sender,message_id,message_hash,effect,destination,human_id,phase,created_at FROM old_jobs;
                 DROP TABLE old_jobs;",
            )
            .unwrap();
            migrate_distribution_on(&mut conn).unwrap();
            let keyed: i64 = conn
                .query_row(
                    "SELECT count(*) FROM pragma_foreign_key_list('distribution_jobs')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(keyed, 0);
            conn.execute("DELETE FROM interaction_matrix_inbox", [])
                .unwrap();
        }
        assert_eq!(jobs(&store), vec![(message, "pending".into(), None)]);
        // The original is gone, so the job retires instead of waiting forever.
        assert!(
            store
                .mailbox_admit(100, fixture.entry, 70_000)
                .unwrap()
                .is_empty()
        );
        assert_eq!(jobs(&store)[0].1, "retired");
    }
}
