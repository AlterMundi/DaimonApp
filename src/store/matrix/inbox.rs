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
    #[serde(default)]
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
    /// The existing receiver tick reserves one passive read per minute.
    /// No producer contract, native return slot, or attempt ledger is used.
    pub(crate) fn mailbox_observation_begin(
        &self,
        human: i64,
        entry: SessionKey,
        now_ms: i64,
    ) -> Result<Option<(i64, i64)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, _) = super::super::presentation::entry_on(&conn, human, entry)?;
        if super::super::stopping::fenced_on(&conn, entry)?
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

    /// Retention, account-scoped distribution identity and the source cursor
    /// share one commit. Merely reading the source cannot produce a taken receipt.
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
        let failure = match read {
            Ok((selected, page)) if selected.session == scan.0 => {
                let mut kept = tx.savepoint()?;
                if retain_mailbox_jobs_on(&kept, &selected, page).is_ok() {
                    kept.commit()?;
                    None
                } else {
                    kept.rollback()?;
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
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn mailbox_observation_status(
        &self,
        human: i64,
        entry: SessionKey,
        now_ms: i64,
    ) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, _) = super::super::presentation::entry_on(&conn, human, entry)?;
        let observed = conn.query_row(
            "SELECT attempted_ms,succeeded_ms,failure FROM mailbox_observations WHERE session_id=?",
            [session],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<String>>(2)?)),
        ).optional()?;
        let pending = conn.query_row(
            "SELECT count(*) FROM distribution_jobs WHERE destination=? AND human_id=? AND phase='pending'",
            params![session,human], |row| row.get::<_, i64>(0),
        )?;
        let health = match &observed {
            None => "awaiting_first_check",
            Some((attempted, _, _)) if now_ms.saturating_sub(*attempted) > 180_000 => {
                "observation_stopped"
            }
            Some((_, _, Some(_))) => "source_unavailable",
            Some((_, Some(_), None)) => "healthy",
            Some(_) => "awaiting_observation",
        };
        Ok(json!({"state":health,"pending":pending,
            "last_attempted_ms":observed.as_ref().map(|row|row.0),
            "last_succeeded_ms":observed.and_then(|row|row.1)}))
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
}

fn retain_mailbox_jobs_on(conn: &Connection, selection: &Selection, page: Page) -> Result<()> {
    let mut jobs = Vec::new();
    for item in &page.items {
        if !item.mailbox || item.state != "available" {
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
    retain_on(conn, selection, page)?;
    for (id, sender, message, hash, effect) in jobs {
        conn.execute(
            "INSERT OR IGNORE INTO distribution_jobs
             (id,sender,message_id,message_hash,effect,destination,human_id,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                id.to_string(),
                sender,
                message,
                hash,
                effect,
                selection.session,
                selection.human,
                now_string()
            ],
        )?;
    }
    Ok(())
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

pub(in crate::store) fn offers_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    selected: &crate::store::HeartbeatInboxSource,
    seen: &std::collections::BTreeMap<String, String>,
) -> Result<Vec<crate::store::heartbeat::producer::Offer>> {
    let (session, native) = super::super::presentation::entry_on(conn, human, entry)?;
    let binding = super::super::presentation::entry_binding(conn, human, entry, session)?;
    let epoch = super::super::stopping::admission_epoch_on(conn, entry)?;
    let mut query=conn.prepare("SELECT m.message_id FROM interaction_matrix_inbox m WHERE m.entry_session=?1 AND m.human_id=?2 AND m.binding=?3 AND m.epoch=?4 AND m.native=?5 AND m.owner=?6 AND m.channel=?7 AND NOT EXISTS(SELECT 1 FROM json_each(?8) x WHERE x.key='matrix-inbox:'||m.message_id) AND NOT EXISTS(SELECT 1 FROM interaction_matrix_results r WHERE r.message_id=m.message_id AND r.human_id=m.human_id) AND NOT(json_extract(m.doc,'$.author.being_ref')=?9 AND json_extract(m.doc,'$.author.embodiment_id')=?10) ORDER BY m.rowid LIMIT 16")?;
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
                selected.source.embodiment_id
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

    #[test]
    fn passive_mailbox_jobs_and_cursor_recover_together_without_a_provider_attempt() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let open = || Store::open(file.path(), &[100], &crate::store::tests::defaults()).unwrap();
        let store = open();
        let entry = SessionKey::new(100, Some(7));
        let session = store
            .ensure_session(entry, 100, &crate::store::tests::defaults())
            .unwrap();
        let owner = MatrixAuthor {
            being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
            embodiment_id: "embodiment:receiver".into(),
        };
        let message = Uuid::now_v7();
        let thread = Uuid::now_v7();
        let page = || {
            serde_json::from_value(json!({
                "schema":"daimon.matrix-inbox-page/v1","source":owner,
                "channel_id":"tribe","after":0,"next_cursor":1,"page_full":false,
                "meaning":"Synthetic authenticated mailbox page",
                "items":[{"inbox_sequence":1,"message_id":message,"message_hash":"b".repeat(64),
                    "author":{"being_ref":format!("dm:being:v1:{}", "B".repeat(43)),
                              "embodiment_id":"embodiment:sender"},
                    "thread_id":thread,"destination":null,"response_context":null,
                    "coordination":null,"text":"Peer content","state":"available","mailbox":true}]
            }))
            .unwrap()
        };

        let lost = store
            .mailbox_observation_begin(100, entry, 60_000)
            .unwrap()
            .unwrap();
        assert!(
            store
                .mailbox_observation_begin(100, entry, 119_999)
                .unwrap()
                .is_none()
        );
        assert_eq!(lost.0, session.id);
        drop(store);
        let store = open();
        let scan = store
            .mailbox_observation_begin(100, entry, 120_000)
            .unwrap()
            .unwrap();
        let selection = store
            .matrix_inbox_selection(100, entry, owner.clone(), "tribe")
            .unwrap();
        assert_eq!(selection.after, 0);
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER refuse_job BEFORE INSERT ON distribution_jobs BEGIN
             SELECT RAISE(ABORT, 'fixture failure after inbox retention'); END;",
            )
            .unwrap();
        store
            .mailbox_observation_finish(scan, Ok((selection.clone(), page())), 120_001)
            .unwrap();
        assert_eq!(
            store
                .matrix_inbox_selection(100, entry, owner.clone(), "tribe")
                .unwrap()
                .after,
            0
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER refuse_job")
            .unwrap();
        let scan = store
            .mailbox_observation_begin(100, entry, 180_000)
            .unwrap()
            .unwrap();
        store
            .mailbox_observation_finish(scan, Ok((selection.clone(), page())), 180_001)
            .unwrap();
        drop(store);

        let store = open();
        assert_eq!(
            store
                .matrix_inbox_selection(100, entry, owner.clone(), "tribe")
                .unwrap()
                .after,
            1
        );
        let scan = store
            .mailbox_observation_begin(100, entry, 240_000)
            .unwrap()
            .unwrap();
        store
            .mailbox_observation_finish(scan, Ok((selection, page())), 240_001)
            .unwrap();
        let conn = store.conn.lock().unwrap();
        let (jobs, pending, executions): (i64, i64, i64) = conn
            .query_row(
                "SELECT (SELECT count(*) FROM distribution_jobs),
                    (SELECT count(*) FROM distribution_jobs WHERE phase='pending'),
                    (SELECT count(*) FROM turns)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!((jobs, pending, executions), (1, 1, 0));
        drop(conn);
        let view = store
            .mailbox_observation_status(100, entry, 420_001)
            .unwrap();
        assert_eq!(view["state"], "observation_stopped");
        assert_eq!(view["pending"], 1);
    }
}
