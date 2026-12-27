//! Retained cross-body correlation. Matrix owns transport and receiving execution;
//! this store neither signs execution approvals nor schedules/activates a peer.
pub(in crate::store) mod foreground;
pub(in crate::store) mod inbox;
pub(in crate::store) mod publication;
pub(in crate::store) mod response;
use super::*;
use crate::interaction::{InputReference, MatrixDestination, RequestRelation};
use anyhow::bail;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn digest(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}
fn canonical_uuid(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|id| id.to_string() == value)
}
fn hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|v| v.is_ascii_digit() || (b'a'..=b'f').contains(&v))
}

/// One selected original cannot also acquire a local/creation destination plan.
/// Called inside the owning admission transaction, never as a preflight alone.
pub(super) fn unclaimed_on(
    conn: &Connection,
    human: i64,
    channel: &str,
    event: &str,
    update: Option<i64>,
) -> Result<()> {
    super::workflows::unclaimed_on(conn, human, channel, event, update)?;
    non_workflow_unclaimed_on(conn, human, channel, event, update)
}

/// Workflow declaration may add a separately identified attributed subtask, but
/// never override a selected goal control or external Matrix original.
pub(super) fn non_workflow_unclaimed_on(
    conn: &Connection,
    human: i64,
    channel: &str,
    event: &str,
    update: Option<i64>,
) -> Result<()> {
    super::goal_controls::unclaimed_on(
        conn,
        human,
        if update.is_some() {
            "telegram"
        } else {
            channel
        },
        event,
    )?;
    if selected_on(conn, human, channel, event, update)?.is_some() {
        bail!("Original input has an immutable Matrix destination");
    }
    Ok(())
}

// Telegram update identity is local to this store, independent of mutable bot
// labels or a creation preflight's deliberately absent presentation channel.
fn selected_on(
    conn: &Connection,
    human: i64,
    channel: &str,
    event: &str,
    update: Option<i64>,
) -> Result<Option<String>> {
    Ok(if let Some(update) = update {
        conn.query_row(
            "SELECT id FROM interaction_matrix_requests WHERE human_id=?1 AND telegram_update=?2",
            params![human, update],
            |r| r.get(0),
        )
        .optional()?
    } else {
        conn.query_row("SELECT id FROM interaction_matrix_requests WHERE human_id=?1 AND source_channel=?2 AND source_event=?3", params![human,channel,event], |r|r.get(0)).optional()?
    })
}

fn owned_on(conn: &Connection, human: i64, entry: SessionKey, id: &str) -> Result<Value> {
    if !canonical_uuid(id) {
        bail!("Canonical Matrix request UUID required");
    }
    let (session, _) = super::presentation::entry_on(conn, human, entry)?;
    let (raw,phase,submission,claimed_source,cursor):(String,String,Option<String>,Option<String>,u64)=conn.query_row("SELECT doc,phase,submission,claimed_source,inspection_cursor FROM interaction_matrix_requests WHERE id=?1 AND human_id=?2 AND entry_session=?3 AND source_channel <> '/we'",params![id,human,session],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).context("Selected Matrix request unavailable")?;
    let request: Value = serde_json::from_str(&raw)?;
    let current = super::presentation::entry_binding(conn, human, entry, session)?
        == request["entry_generation"]
        && super::stopping::admission_epoch_on(conn, entry)? == request["epoch"]
        && !super::stopping::fenced_on(conn, entry)?
        && !super::maintenance_writer_held_on(conn, entry)?;
    Ok(
        json!({"request":request,"phase":phase,"current":current,"inspection_cursor":cursor,
        "claimed_source":claimed_source.map(|s|serde_json::from_str::<Value>(&s)).transpose()?,
        "submission":submission.map(|s|serde_json::from_str::<Value>(&s)).transpose()?,
        "execution":"Not authorized by retention or transport; receiving admission remains Matrix-owned"}),
    )
}

impl Store {
    pub(super) fn init_matrix(&self) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute_batch(
            "CREATE TABLE IF NOT EXISTS interaction_matrix_requests(
                id TEXT PRIMARY KEY,human_id INTEGER NOT NULL,entry_session INTEGER NOT NULL,
                source_channel TEXT NOT NULL,source_event TEXT NOT NULL,telegram_update INTEGER,doc TEXT NOT NULL,
                phase TEXT NOT NULL,submission TEXT,created_at TEXT NOT NULL,
                UNIQUE(human_id,source_channel,source_event),UNIQUE(human_id,telegram_update));
             CREATE TABLE IF NOT EXISTS interaction_matrix_results(
                message_id TEXT PRIMARY KEY,request_id TEXT NOT NULL REFERENCES interaction_matrix_requests(id),
                human_id INTEGER NOT NULL,doc TEXT NOT NULL,created_at TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS interaction_matrix_result_request ON interaction_matrix_results(request_id);
             CREATE TABLE IF NOT EXISTS interaction_matrix_inbox(
               entry_session INTEGER NOT NULL,human_id INTEGER NOT NULL,message_id TEXT NOT NULL,
               binding TEXT NOT NULL,epoch TEXT NOT NULL,native TEXT NOT NULL,channel TEXT NOT NULL,
               owner TEXT NOT NULL,doc TEXT NOT NULL,created_at TEXT NOT NULL,
               PRIMARY KEY(entry_session,human_id,message_id));
             CREATE TABLE IF NOT EXISTS distribution_jobs(
               id TEXT PRIMARY KEY, sender TEXT NOT NULL, message_id TEXT NOT NULL,
               message_hash TEXT NOT NULL, effect TEXT NOT NULL, destination INTEGER NOT NULL,
               human_id INTEGER NOT NULL, phase TEXT NOT NULL DEFAULT 'pending',
               created_at TEXT NOT NULL,
               UNIQUE(sender,message_id,effect,destination));
             CREATE TABLE IF NOT EXISTS mailbox_observations(
               session_id INTEGER PRIMARY KEY,
               attempted_ms INTEGER NOT NULL, succeeded_ms INTEGER, failure TEXT);"
        )?;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        inbox::migrate_distribution_on(&mut conn)?;
        super::add_column_if_missing(&conn, "interaction_matrix_requests", "claude_input", "TEXT")?;
        super::add_column_if_missing(&conn, "interaction_matrix_inbox", "handling", "TEXT")?;
        super::add_column_if_missing(
            &conn,
            "interaction_matrix_requests",
            "claimed_source",
            "TEXT",
        )?;
        super::add_column_if_missing(
            &conn,
            "interaction_matrix_requests",
            "inspection_cursor",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        super::add_column_if_missing(
            &conn,
            "interaction_matrix_results",
            "reported_revision",
            "TEXT",
        )?;
        conn.execute_batch("CREATE INDEX IF NOT EXISTS interaction_matrix_pending_attention ON interaction_matrix_results(human_id) WHERE reported_revision IS NULL")?;
        Ok(())
    }

    /// [`Self::interaction_matrix_prepare_of`] for an original of this engine.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn interaction_matrix_prepare(
        &self,
        entry: SessionKey,
        human: i64,
        native: &str,
        reference: &InputReference,
        channel: &str,
        label: &str,
        destination: &MatrixDestination,
        relation: RequestRelation,
        closed: &tokio_util::sync::CancellationToken,
    ) -> Result<Value> {
        self.interaction_matrix_prepare_of(
            entry,
            human,
            native,
            reference,
            channel,
            label,
            destination,
            relation,
            None,
            closed,
        )
    }

    /// Freeze selected original content, destination and return scope atomically.
    /// There is no native write or receiving model call at this boundary.
    /// `written`: the original as the flag journal keeps it, for a conversation
    /// of the new core, which has no turn of this engine to find it by.
    #[allow(clippy::too_many_arguments)]
    pub fn interaction_matrix_prepare_of(
        &self,
        entry: SessionKey,
        human: i64,
        native: &str,
        reference: &InputReference,
        channel: &str,
        label: &str,
        destination: &MatrixDestination,
        relation: RequestRelation,
        written: Option<crate::interaction::SourceInput>,
        closed: &tokio_util::sync::CancellationToken,
    ) -> Result<Value> {
        reference.validate()?;
        destination.validate()?;
        if label.is_empty()
            || label.len() > 128
            || relation.requests().len() > 4
            || relation
                .requests()
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                != relation.requests().len()
            || !matches!(&relation, RequestRelation::New) && relation.requests().is_empty()
        {
            bail!("Invalid selected Matrix request relation");
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (session, current_native) = super::presentation::entry_on(&tx, human, entry)?;
        if current_native != native || closed.is_cancelled() {
            bail!("Integrating execution changed or closed");
        }
        let (source_channel, event) = match reference {
            InputReference::Telegram(id) => (channel.to_owned(), id.to_string()),
            InputReference::Conversation(id) => ("conversation".into(), id.clone()),
        };
        let id = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("matrix-input/v1:{human}:{source_channel}:{event}").as_bytes(),
        )
        .to_string();
        if let Some(id) = selected_on(&tx, human, &source_channel, &event, reference.update())? {
            let mut result = owned_on(&tx, human, entry, &id)?;
            if result["request"]["destination"] != serde_json::to_value(destination)?
                || result["request"]["relation"] != serde_json::to_value(&relation)?
            {
                bail!("Original Matrix destination and relation are immutable");
            }
            result["new_request"] = json!(false);
            return Ok(result);
        }
        let journaled = written.is_some();
        let source = match written {
            Some(source) => {
                unclaimed_on(&tx, human, &source_channel, &event, reference.update())?;
                source
            }
            None => {
                super::dialogue::original_on(&tx, entry, human, native, reference, channel, false)?
                    .0
            }
        };
        if !journaled
            && let InputReference::Conversation(input) = reference
            && super::conversation_inputs::read_on(&tx, input, human)?
                .visual
                .is_some()
        {
            bail!("This selected Matrix adapter does not carry a visual attachment");
        }
        let local = super::interaction::selected_local_dispatch_on(
            &tx,
            human,
            &source_channel,
            &event,
            reference.update(),
        )?;
        let creating:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM interaction_creations WHERE human_id=?1 AND input_update=?2)",params![human,reference],|r|r.get(0))?;
        if local
            || creating
            || source.text.trim().is_empty()
            || source.text.len() > 16000
            || source.text.starts_with('/')
            || !source.target_sessions.is_empty()
        {
            bail!("Original is already selected or unsupported for this Matrix text route");
        }
        // Source text remains exact. Only explicitly selected same-destination
        // parents are included, never entire private session histories.
        let mut parents = vec![];
        let mut context_bytes = source.text.len();
        for parent in relation.requests() {
            let retained = owned_on(&tx, human, entry, parent)?;
            if retained["request"]["destination"] != serde_json::to_value(destination)? {
                bail!("Matrix relation cannot change recipient");
            }
            let text = retained["request"]["original"]["text"]
                .as_str()
                .context("Original Matrix parent unavailable")?;
            context_bytes += text.len();
            parents.push(
                json!({"request":parent,"binding":retained["request"]["binding"],"text":text,"input_kind":if retained["request"]["original"]["transcription"].is_null(){"human_text"}else{"committed_machine_transcript"}}),
            );
        }
        // Reserve 1024 bytes of the SDK's 16384-byte relay for fixed schema,
        // UUID, and bounded execution reference (200-byte name, 16-digit revision).
        // Check serialized UTF-8, including escaping, before consuming the input.
        let content = json!({"text":source.text,"context":parents,"input_kind":if source.transcription.is_none(){"human_text"}else{"committed_machine_transcript"}});
        if context_bytes > 24000 || content.to_string().len() > 15360 {
            bail!("Selected Matrix context exceeds the bounded package");
        }
        let generation = super::presentation::entry_binding(&tx, human, entry, session)?;
        let epoch = super::stopping::admission_epoch_on(&tx, entry)?;
        if super::stopping::fenced_on(&tx, entry)? || super::maintenance_writer_held_on(&tx, entry)?
        {
            bail!("Integrating entry is fenced");
        }
        let mut request = json!({"schema":"telecodex.matrix-request/v1","id":id,"human":human,
            "entry":entry,"entry_session":session,"entry_generation":generation,"entry_native":native,
            "input_ref":reference,"epoch":epoch,"original":source,"destination":destination,
            "label":label,"relation":relation,"parents":parents});
        request["binding"] = json!(digest(&request));
        tx.execute("INSERT INTO interaction_matrix_requests(id,human_id,entry_session,source_channel,source_event,telegram_update,doc,phase,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,'awaiting_execution',?8)",params![id,human,session,source_channel,event,reference.update(),request.to_string(),now_string()])?;
        if !journaled && let InputReference::Conversation(input) = reference {
            // Consuming the original is atomic with the whole external plan.
            tx.execute("UPDATE conversation_inputs SET phase='matrix_requested' WHERE id=?1 AND human_id=?2",params![input,human])?;
        }
        if closed.is_cancelled() {
            bail!("Matrix selection closed before commitment");
        }
        let mut result = owned_on(&tx, human, entry, &id)?;
        result["new_request"] = json!(true);
        tx.commit()?;
        Ok(result)
    }

    /// Claim one selected technical send before any external effect. A lost host
    /// outcome remains submitting/uncertain and is never automatically replayed.
    pub fn interaction_matrix_claim(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        binding: &str,
        source: &MatrixAuthor,
        closed: &tokio_util::sync::CancellationToken,
    ) -> Result<bool> {
        MatrixDestination::Body {
            being_ref: source.being_ref.clone(),
            embodiment_id: source.embodiment_id.clone(),
        }
        .validate()?;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let selected = owned_on(&tx, human, entry, id)?;
        if selected["request"]["binding"] != binding
            || selected["current"] != true
            || closed.is_cancelled()
        {
            bail!("Selected Matrix send changed, closed or fenced before admission");
        }
        if !selected["claimed_source"].is_null()
            && selected["claimed_source"] != serde_json::to_value(source)?
        {
            bail!("Selected Matrix source is already frozen for this original");
        }
        if selected["phase"] != "awaiting_execution" {
            return Ok(false);
        }
        let changed = tx.execute("UPDATE interaction_matrix_requests SET phase='submitting',claimed_source=?2 WHERE id=?1 AND phase='awaiting_execution' AND claimed_source IS NULL", params![id,serde_json::to_string(source)?])?;
        tx.commit()?;
        Ok(changed == 1)
    }

    pub fn interaction_matrix_uncertain(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        owned_on(&conn, human, entry, id)?;
        // A late failed host observation must not erase a verified reply.
        conn.execute("UPDATE interaction_matrix_requests SET phase='submission_uncertain' WHERE id=?1 AND phase='submitting'", [id])?;
        Ok(())
    }

    pub fn interaction_matrix_submitted(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        binding: &str,
        source: &MatrixAuthor,
        value: &MatrixSubmission,
    ) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let selected = owned_on(&tx, human, entry, id)?;
        let expected_send = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("telecodex.matrix/request:{id}").as_bytes(),
        )
        .to_string();
        if selected["request"]["binding"] != binding
            || !matches!(
                selected["phase"].as_str(),
                Some("submitting" | "submission_uncertain" | "submitted" | "reply_received")
            )
            || serde_json::to_value(&value.destination)? != selected["request"]["destination"]
            || selected["claimed_source"] != serde_json::to_value(source)?
            || value.author != *source
            || value.send_id != expected_send
            || value.thread_id != id
            || !canonical_uuid(&value.message_id)
            || !hash(&value.message_hash)
            || !selected["submission"].is_null()
                && selected["submission"] != serde_json::to_value(value)?
        {
            bail!("Matrix host outcome differs from the claimed original and fixed source");
        }
        tx.execute("UPDATE interaction_matrix_requests SET submission=?2,phase=CASE WHEN phase='reply_received' THEN phase ELSE 'submitted' END WHERE id=?1", params![id,serde_json::to_string(value)?])?;
        tx.commit()?;
        drop(conn);
        self.interaction_matrix_status(human, entry, id)
    }

    pub fn interaction_matrix_message_status(
        &self,
        human: i64,
        entry: SessionKey,
        message: &str,
    ) -> Result<Value> {
        if !canonical_uuid(message) {
            bail!("Canonical Matrix event UUID required");
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        let id: String = conn.query_row(
            "SELECT request_id FROM interaction_matrix_results WHERE message_id=?1 AND human_id=?2",
            params![message, human],
            |r| r.get(0),
        )?;
        drop(conn);
        self.interaction_matrix_status(human, entry, &id)
    }

    pub fn interaction_matrix_status(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
    ) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut result = owned_on(&conn, human, entry, id)?;
        let mut query=conn.prepare("SELECT rowid,doc FROM interaction_matrix_results WHERE request_id=?1 AND human_id=?2 ORDER BY rowid DESC LIMIT 8")?;
        let rows = query
            .query_map(params![id, human], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        result["results"] = json!(
            rows.into_iter()
                .map(|(sequence, doc)| Ok(
                    json!({"sequence":sequence,"result":serde_json::from_str::<Value>(&doc)?})
                ))
                .collect::<Result<Vec<_>>>()?
        );
        Ok(result)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatrixAuthor {
    pub being_ref: String,
    pub embodiment_id: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatrixSubmission {
    pub send_id: String,
    pub message_id: String,
    pub message_hash: String,
    pub thread_id: String,
    pub author: MatrixAuthor,
    pub destination: MatrixDestination,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MatrixReplyKind {
    Speech,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatrixReturn {
    pub request: String,
    pub binding: String,
    pub submission: MatrixSubmission,
    pub message_id: String,
    pub message_hash: String,
    pub author: MatrixAuthor,
    pub text: String,
    // Absent keeps exact historical typed-worker callback bytes. Never infer
    // completion from absence; the canonical presentation remains completed:null.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_kind: Option<MatrixReplyKind>,
}
impl Store {
    /// Trusted receiving host only, after SDK signature/parent verification.
    /// This records evidence and never admits a peer or calls a native writer.
    pub fn interaction_matrix_return(
        &self,
        human: i64,
        entry: SessionKey,
        value: &MatrixReturn,
    ) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        retain_return_on(&tx, human, entry, value)?;
        tx.commit()?;
        drop(conn);
        self.interaction_matrix_status(human, entry, &value.request)
    }
}

/// One verified selected-thread page. Its cursor and canonical replies commit together.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatrixReadPage {
    pub after: u64,
    pub next_cursor: u64,
    pub results: Vec<MatrixReturn>,
    pub page_full: bool,
}

impl Store {
    pub fn interaction_matrix_inspection(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        page: &MatrixReadPage,
    ) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let selected = owned_on(&tx, human, entry, id)?;
        if !matches!(
            selected["phase"].as_str(),
            Some("submitted" | "reply_received")
        ) || page.next_cursor < page.after
            || page.next_cursor > 9_007_199_254_740_991
            || page.results.len() > 3
            || page.results.len() as u64 > page.next_cursor - page.after
            || page
                .results
                .iter()
                .any(|r| r.request != id || r.binding != selected["request"]["binding"])
        {
            bail!("Selected Matrix inspection differs from the retained request");
        }
        for reply in &page.results {
            retain_return_on(&tx, human, entry, reply)?;
        }
        // Only a page covering the saved cursor advances contiguous progress.
        // Explicit historical/future reads cannot regress it or skip a gap.
        tx.execute("UPDATE interaction_matrix_requests SET inspection_cursor=CASE WHEN ?3<=inspection_cursor THEN MAX(inspection_cursor,?2) ELSE inspection_cursor END WHERE id=?1",
            params![id, page.next_cursor, page.after])?;
        tx.commit()?;
        drop(conn);
        let mut current = self.interaction_matrix_status(human, entry, id)?;
        current["inspection"] = json!({"after":page.after,"next_cursor":page.next_cursor,"page_full":page.page_full,"canonical_replies":page.results.len(),"native_input":false});
        Ok(current)
    }
}

fn retain_return_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    value: &MatrixReturn,
) -> Result<()> {
    let selected = owned_on(conn, human, entry, &value.request)?;
    let destination: MatrixDestination =
        serde_json::from_value(selected["request"]["destination"].clone())?;
    let actual_peer = MatrixDestination::Body {
        being_ref: value.author.being_ref.clone(),
        embodiment_id: value.author.embodiment_id.clone(),
    };
    actual_peer.validate()?;
    let source = MatrixDestination::Body {
        being_ref: value.submission.author.being_ref.clone(),
        embodiment_id: value.submission.author.embodiment_id.clone(),
    };
    source.validate()?;
    if value.binding != selected["request"]["binding"]
        || value.submission.destination != destination
        || value.author.being_ref != destination.being()
        || matches!(&destination,MatrixDestination::Body{embodiment_id,..} if embodiment_id!=&value.author.embodiment_id)
        || [
            &value.message_id,
            &value.submission.send_id,
            &value.submission.message_id,
            &value.submission.thread_id,
        ]
        .iter()
        .any(|id| !canonical_uuid(id))
        || !hash(&value.message_hash)
        || !hash(&value.submission.message_hash)
        || value.text.trim().is_empty()
        || value.text.len() > 16000
    {
        bail!("Matrix return differs from the immutable selected origin and recipient");
    }
    if !selected["claimed_source"].is_null() {
        let expected_send = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("telecodex.matrix/request:{}", value.request).as_bytes(),
        )
        .to_string();
        if selected["claimed_source"] != serde_json::to_value(&value.submission.author)?
            || value.submission.send_id != expected_send
            || value.submission.thread_id != value.request
        {
            bail!("Matrix return differs from the retained technical claim");
        }
    }
    let submission = serde_json::to_string(&value.submission)?;
    if !selected["submission"].is_null()
        && selected["submission"] != serde_json::to_value(&value.submission)?
    {
        bail!("Matrix request submission identity is immutable");
    }
    let doc = serde_json::to_string(value)?;
    if conn.execute("INSERT OR IGNORE INTO interaction_matrix_results(message_id,request_id,human_id,doc,created_at) VALUES(?1,?2,?3,?4,?5)",params![value.message_id,value.request,human,doc,now_string()])?==0 {
            let previous:String=conn.query_row("SELECT doc FROM interaction_matrix_results WHERE message_id=?",[&value.message_id],|r|r.get(0))?;
            if previous!=doc {bail!("Canonical Matrix reply identity was reused with different content");}
        }
    conn.execute(
        "UPDATE interaction_matrix_requests SET submission=?2,phase='reply_received' WHERE id=?1",
        params![value.request, submission],
    )?;
    Ok(())
}

/// Pending source-linked offers, using the canonical presentation reader.
/// No remote read, new queue, source-text copy or model admission occurs here.
pub(super) fn attention_on(conn: &Connection, human: i64, entry: SessionKey) -> Result<Value> {
    attention_excluding_on(conn, human, entry, "{}")
}

/// Matrix replies and their source revisions are immutable within an entry
/// binding. Exclude reviewed identities before LIMIT without incorporating them.
pub(super) fn heartbeat_attention_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    seen: &std::collections::BTreeMap<String, String>,
) -> Result<Value> {
    attention_excluding_on(conn, human, entry, &serde_json::to_string(seen)?)
}

fn attention_excluding_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    seen: &str,
) -> Result<Value> {
    let (session, _) = super::presentation::entry_on(conn, human, entry)?;
    let binding = super::presentation::entry_binding(conn, human, entry, session)?;
    let epoch = super::stopping::admission_epoch_on(conn, entry)?;
    if super::stopping::fenced_on(conn, entry)? || super::maintenance_writer_held_on(conn, entry)? {
        return Ok(
            json!({"envelopes":[],"available":false,"reason":"entry_fenced","has_more":false}),
        );
    }
    let mut query = conn.prepare("SELECT r.message_id FROM interaction_matrix_results r JOIN interaction_matrix_requests m ON m.id=r.request_id WHERE r.human_id=?1 AND m.human_id=?1 AND m.entry_session=?2 AND r.reported_revision IS NULL AND json_extract(m.doc,'$.entry_generation')=?3 AND json_extract(m.doc,'$.epoch')=?4 AND NOT EXISTS(SELECT 1 FROM interaction_matrix_requests c JOIN json_each(c.doc,'$.relation.requests') p WHERE c.human_id=?1 AND c.entry_session=?2 AND json_extract(c.doc,'$.relation.kind')='amends' AND p.value=m.id) AND NOT EXISTS(SELECT 1 FROM json_each(?5) reviewed WHERE reviewed.key='matrix:'||r.message_id) ORDER BY r.rowid LIMIT 17")?;
    let ids = query
        .query_map(params![human, session, binding, epoch, seen], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut envelopes = vec![];
    for id in ids.iter().take(16) {
        let source = super::presentation::source_on(conn, human, entry, &format!("matrix:{id}"))?
            .context("Canonical Matrix source unavailable")?;
        anyhow::ensure!(
            source["current"] == true,
            "Matrix attention source no longer current"
        );
        envelopes.push(json!({"source":source["id"],"revision":source["revision"],"request_id":source["request_id"],"author":source["source_author"],"message_hash":source["matrix_message_hash"],"reply_kind":source["reply_kind"],"text_characters":source["text_characters"],"text_sha256":source["text_sha256"],"reason":"matrix_reply_available","completed":Value::Null,"internal_evidence":true,
            "reader":{"operation":"conversation_part","arguments":{"source":source["id"],"revision":source["revision"],"offset":0}},
            "after_incorporation":{"operation":"matrix_reported","arguments":{"message_id":id,"revision":source["revision"]}}}));
    }
    Ok(
        json!({"envelopes":envelopes,"available":true,"has_more":ids.len()>16,"max_envelopes":16,"automatic_native_return":false,"publication_grant":false}),
    )
}

impl Store {
    /// Exact acknowledgment means integrator-reported incorporation only.
    pub fn interaction_matrix_reported(
        &self,
        human: i64,
        entry: SessionKey,
        native: &str,
        message: &str,
        revision: &str,
    ) -> Result<()> {
        if !canonical_uuid(message) || !hash(revision) {
            bail!("Canonical Matrix message and exact source revision required");
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (_, current_native) = super::presentation::entry_on(&tx, human, entry)?;
        let source =
            super::presentation::source_on(&tx, human, entry, &format!("matrix:{message}"))?
                .context("Canonical Matrix source unavailable")?;
        if current_native != native || source["current"] != true || source["revision"] != revision {
            bail!("Matrix attention source no longer current for this owner/revision");
        }
        let previous: Option<String> = tx.query_row("SELECT reported_revision FROM interaction_matrix_results WHERE message_id=?1 AND human_id=?2",params![message,human],|r|r.get(0))?;
        if previous.as_deref().is_some_and(|r| r != revision) {
            bail!("Matrix incorporation revision is immutable");
        }
        tx.execute("UPDATE interaction_matrix_results SET reported_revision=?2 WHERE message_id=?1 AND human_id=?3",params![message,revision,human])?;
        tx.commit()?;
        Ok(())
    }
}

/// SDK-originated canonical text, not a fabricated native turn or human input.
pub(super) fn result_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    id: &str,
) -> Result<Option<Value>> {
    let raw:Option<(String,String)>=conn.query_row("SELECT request_id,doc FROM interaction_matrix_results WHERE message_id=?1 AND human_id=?2",params![id,human],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
    let Some((request_id, raw)) = raw else {
        return Ok(None);
    };
    let selected = owned_on(conn, human, entry, &request_id)?;
    let result: MatrixReturn = serde_json::from_str(&raw)?;
    let session = selected["request"]["entry_session"]
        .as_i64()
        .context("Matrix source logical entry unavailable")?;
    let correction:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM interaction_matrix_requests m JOIN json_each(m.doc,'$.relation.requests') parent WHERE m.human_id=?1 AND m.entry_session=?2 AND json_extract(m.doc,'$.relation.kind')='amends' AND parent.value=?3)",params![human,session,request_id],|r|r.get(0))?;
    let mut source = json!({"id":format!("matrix:{id}"),"kind":"matrix_result","text":result.text,
        "label":format!("#{}",selected["request"]["label"].as_str().unwrap_or("Matrix")),
        "request_id":request_id,"current":selected["current"]==true && !correction,
        "correction_pending":correction,"completed":Value::Null,
        "native_binding_current":selected["current"],"delivery_phase":"retained",
        "source_author":result.author,"matrix_message_hash":result.message_hash,
        "verification":"Receiving host reports SDK-verified event and exact reply parent; no native incorporation or task completion claimed"});
    if let Some(kind) = result.reply_kind {
        source["reply_kind"] = json!(kind);
    }
    Ok(Some(source))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::TurnRequest;
    use tokio_util::sync::CancellationToken;

    fn setup() -> (tempfile::NamedTempFile, Store, SessionKey) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store =
            Store::open(file.path(), &[100, 101], &super::super::tests::defaults()).unwrap();
        let entry = SessionKey::new(100, Some(1));
        store
            .ensure_session(entry, 100, &super::super::tests::defaults())
            .unwrap();
        store
            .set_session_codex_thread(entry, "entry-native")
            .unwrap();
        (file, store, entry)
    }
    fn original(store: &Store, entry: SessionKey, id: i64) -> InputReference {
        let update:crate::telegram::Update=serde_json::from_value(json!({"update_id":id,"message":{"message_id":id,"message_thread_id":entry.thread_id,"from":{"id":100,"is_bot":false,"first_name":"Human"},"chat":{"id":entry.chat_id,"type":"private"},"text":format!("The exact retained question {id}")}})).unwrap();
        store.admit_update(&update).unwrap();
        store.begin_update(id).unwrap();
        store.mark_update_queued(id).unwrap();
        let session = store.get_session(entry).unwrap().unwrap();
        let turn = store
            .record_turn_started(
                session.id,
                &TurnRequest {
                    session_key: entry,
                    from_user_id: 100,
                    prompt: "Owning entry context".into(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap();
        store
            .record_turn_native_thread(turn, "entry-native")
            .unwrap();
        store.link_update_turn(id, turn).unwrap();
        InputReference::Telegram(id)
    }
    fn destination() -> MatrixDestination {
        MatrixDestination::Body {
            being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
            embodiment_id: "embodiment:receiver".into(),
        }
    }
    fn prepare(store: &Store, entry: SessionKey, reference: &InputReference) -> Value {
        store
            .interaction_matrix_prepare(
                entry,
                100,
                "entry-native",
                reference,
                "telegram:fixture",
                "SelectedPeer",
                &destination(),
                RequestRelation::New,
                &CancellationToken::new(),
            )
            .unwrap()
    }
    fn reply(request: &Value) -> MatrixReturn {
        MatrixReturn {
            request: request["id"].as_str().unwrap().into(),
            binding: request["binding"].as_str().unwrap().into(),
            submission: MatrixSubmission {
                send_id: Uuid::now_v7().to_string(),
                message_id: Uuid::now_v7().to_string(),
                message_hash: "a".repeat(64),
                thread_id: Uuid::now_v7().to_string(),
                author: MatrixAuthor {
                    being_ref: format!("dm:being:v1:{}", "B".repeat(43)),
                    embodiment_id: "embodiment:source".into(),
                },
                destination: destination(),
            },
            message_id: Uuid::now_v7().to_string(),
            message_hash: "b".repeat(64),
            author: MatrixAuthor {
                being_ref: destination().being().into(),
                embodiment_id: "embodiment:receiver".into(),
            },
            text: "The actual canonical external answer".into(),
            reply_kind: None,
        }
    }
    #[test]
    fn matrix_attention_uses_bounded_canonical_sources_and_exact_incorporation() {
        let (file, store, entry) = setup();
        let reference = original(&store, entry, 78);
        let selected = prepare(&store, entry, &reference);
        let first = reply(&selected["request"]);
        for index in 0..18 {
            let mut callback = first.clone();
            callback.message_id = if index == 0 {
                first.message_id.clone()
            } else {
                Uuid::now_v7().to_string()
            };
            callback.text = format!("Selected Matrix evidence {index} — α");
            store
                .interaction_matrix_return(100, entry, &callback)
                .unwrap();
        }
        // A pre-feature database retains canonical replies and starts with no
        // asserted incorporation markers when the supported migration runs.
        store.conn.lock().unwrap().execute_batch("DROP INDEX interaction_matrix_pending_attention; ALTER TABLE interaction_matrix_results DROP COLUMN reported_revision").unwrap();
        drop(store);
        let store =
            Store::open(file.path(), &[100, 101], &super::super::tests::defaults()).unwrap();
        let attention = store.interaction_workflow_attention(100, entry).unwrap();
        assert_eq!(
            attention["matrix"]["envelopes"].as_array().unwrap().len(),
            16
        );
        assert_eq!(attention["matrix"]["has_more"], true);
        // Reviewing a bounded window does not incorporate it. The producer
        // must still reach later immutable replies before applying its limit.
        let seen = attention["matrix"]["envelopes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["source"].as_str().unwrap().to_owned(),
                    e["revision"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        let next = heartbeat_attention_on(&store.conn.lock().unwrap(), 100, entry, &seen).unwrap();
        assert_eq!(next["envelopes"].as_array().unwrap().len(), 2);
        assert_eq!(next["has_more"], false);
        assert!(!next["envelopes"].as_array().unwrap().iter().any(|e| {
            attention["matrix"]["envelopes"]
                .as_array()
                .unwrap()
                .contains(e)
        }));
        assert_eq!(
            store.interaction_workflow_attention(100, entry).unwrap()["matrix"]["envelopes"]
                .as_array()
                .unwrap()
                .len(),
            16
        );

        assert!(
            !attention["matrix"]
                .to_string()
                .contains("Selected Matrix evidence")
        );
        let envelope = &attention["matrix"]["envelopes"][0];
        let revision = envelope["revision"].as_str().unwrap().to_owned();
        let part = store
            .interaction_presentation_part(
                100,
                entry,
                envelope["source"].as_str().unwrap(),
                &revision,
                0,
            )
            .unwrap();
        assert_eq!(part["text"], "Selected Matrix evidence 0 — α");
        assert_eq!(part["completed"], Value::Null);
        assert!(
            store
                .interaction_matrix_reported(
                    100,
                    entry,
                    "other-native",
                    &first.message_id,
                    &revision
                )
                .is_err()
        );
        assert!(
            store
                .interaction_matrix_reported(
                    101,
                    entry,
                    "entry-native",
                    &first.message_id,
                    &revision
                )
                .is_err()
        );
        assert!(
            store
                .interaction_matrix_reported(
                    100,
                    entry,
                    "entry-native",
                    &first.message_id,
                    &"0".repeat(64)
                )
                .is_err()
        );
        store
            .interaction_matrix_reported(100, entry, "entry-native", &first.message_id, &revision)
            .unwrap();
        store
            .interaction_matrix_reported(100, entry, "entry-native", &first.message_id, &revision)
            .unwrap();
        drop(store);
        let store =
            Store::open(file.path(), &[100, 101], &super::super::tests::defaults()).unwrap();
        let attention = store.interaction_workflow_attention(100, entry).unwrap();
        let pending = attention["matrix"]["envelopes"].as_array().unwrap();
        assert_eq!(pending.len(), 16);
        assert!(
            pending
                .iter()
                .all(|e| e["source"] != format!("matrix:{}", first.message_id))
        );
        for envelope in pending {
            store
                .interaction_matrix_reported(
                    100,
                    entry,
                    "entry-native",
                    envelope["after_incorporation"]["arguments"]["message_id"]
                        .as_str()
                        .unwrap(),
                    envelope["revision"].as_str().unwrap(),
                )
                .unwrap();
        }
        assert_eq!(
            store.interaction_workflow_attention(100, entry).unwrap()["matrix"]["envelopes"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let correction = original(&store, entry, 79);
        store
            .interaction_matrix_prepare(
                entry,
                100,
                "entry-native",
                &correction,
                "telegram:fixture",
                "SelectedPeer",
                &destination(),
                RequestRelation::Amends(vec![first.request.clone()]),
                &CancellationToken::new(),
            )
            .unwrap();
        assert!(
            store.interaction_workflow_attention(100, entry).unwrap()["matrix"]["envelopes"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .interaction_matrix_reported(
                    100,
                    entry,
                    "entry-native",
                    &first.message_id,
                    &revision
                )
                .is_err()
        );
        store
            .set_session_codex_thread(entry, "successor-native")
            .unwrap();
        assert!(
            store.interaction_workflow_attention(100, entry).unwrap()["matrix"]["envelopes"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .interaction_matrix_reported(
                    100,
                    entry,
                    "successor-native",
                    &first.message_id,
                    &revision
                )
                .is_err()
        );
    }

    #[test]
    fn inspection_page_is_atomic_monotonic_and_resumes_after_migration() {
        let (file, store, entry) = setup();
        let reference = original(&store, entry, 79);
        let selected = prepare(&store, entry, &reference);
        let first = reply(&selected["request"]);
        store.interaction_matrix_return(100, entry, &first).unwrap();
        let mut next = first.clone();
        next.message_id = Uuid::now_v7().to_string();
        next.message_hash = "c".repeat(64);
        next.text = "A later signed reply".into();
        let mut invalid = next.clone();
        invalid.message_id = Uuid::now_v7().to_string();
        invalid.text.clear();
        let page = MatrixReadPage {
            after: 0,
            next_cursor: 10,
            results: vec![next.clone(), invalid],
            page_full: false,
        };
        assert!(
            store
                .interaction_matrix_inspection(100, entry, &first.request, &page)
                .is_err()
        );
        let status = store
            .interaction_matrix_status(100, entry, &first.request)
            .unwrap();
        assert_eq!(status["inspection_cursor"], 0);
        assert_eq!(status["results"].as_array().unwrap().len(), 1);
        let page = MatrixReadPage {
            results: vec![next],
            ..page
        };
        assert!(
            store
                .interaction_matrix_inspection(101, entry, &first.request, &page)
                .is_err()
        );
        let status = store
            .interaction_matrix_inspection(100, entry, &first.request, &page)
            .unwrap();
        assert_eq!(status["inspection_cursor"], 10);
        assert_eq!(status["results"].as_array().unwrap().len(), 2);
        let historical = MatrixReadPage {
            after: 0,
            next_cursor: 3,
            results: vec![first.clone()],
            page_full: false,
        };
        assert_eq!(
            store
                .interaction_matrix_inspection(100, entry, &first.request, &historical)
                .unwrap()["inspection_cursor"],
            10
        );
        let gap = MatrixReadPage {
            after: 11,
            next_cursor: 20,
            results: vec![],
            page_full: false,
        };
        assert_eq!(
            store
                .interaction_matrix_inspection(100, entry, &first.request, &gap)
                .unwrap()["inspection_cursor"],
            10
        );
        drop(store);
        let store =
            Store::open(file.path(), &[100, 101], &super::super::tests::defaults()).unwrap();
        assert_eq!(
            store
                .interaction_matrix_status(100, entry, &first.request)
                .unwrap()["inspection_cursor"],
            10
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch("ALTER TABLE interaction_matrix_requests DROP COLUMN inspection_cursor")
            .unwrap();
        drop(store);
        let store =
            Store::open(file.path(), &[100, 101], &super::super::tests::defaults()).unwrap();
        let status = store
            .interaction_matrix_status(100, entry, &first.request)
            .unwrap();
        assert_eq!(status["inspection_cursor"], 0);
        assert_eq!(status["results"].as_array().unwrap().len(), 2);
        store
            .set_session_codex_thread(entry, "retired-native")
            .unwrap();
        let historical = store
            .interaction_matrix_inspection(100, entry, &first.request, &page)
            .unwrap();
        assert_eq!(historical["current"], false);
        assert_eq!(historical["inspection"]["native_input"], false);
    }

    #[test]
    fn signed_speech_retains_provenance_without_completion_and_survives_reopen() {
        let (file, store, entry) = setup();
        let reference = original(&store, entry, 80);
        let selected = prepare(&store, entry, &reference);
        let mut callback = reply(&selected["request"]);
        assert!(
            serde_json::to_value(&callback)
                .unwrap()
                .get("reply_kind")
                .is_none()
        );
        callback.reply_kind = Some(MatrixReplyKind::Speech);
        let received = store
            .interaction_matrix_return(100, entry, &callback)
            .unwrap();
        assert_eq!(received["results"][0]["result"]["reply_kind"], "speech");
        let conn = store.conn.lock().unwrap();
        let source = result_on(&conn, 100, entry, &callback.message_id)
            .unwrap()
            .unwrap();
        assert_eq!(source["reply_kind"], "speech");
        assert_eq!(source["completed"], Value::Null);
        assert_eq!(
            source["source_author"],
            serde_json::to_value(&callback.author).unwrap()
        );
        drop(conn);
        drop(store);
        let reopened =
            Store::open(file.path(), &[100, 101], &super::super::tests::defaults()).unwrap();
        reopened
            .interaction_matrix_return(100, entry, &callback)
            .unwrap();
        assert_eq!(
            reopened
                .interaction_matrix_status(100, entry, &callback.request)
                .unwrap()["results"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let mut invalid = serde_json::to_value(&callback).unwrap();
        invalid["reply_kind"] = json!("human_approval");
        assert!(serde_json::from_value::<MatrixReturn>(invalid).is_err());
    }

    #[test]
    fn technical_claim_survives_duplicates_restart_and_uncertain_outcome() {
        let (file, store, entry) = setup();
        let reference = original(&store, entry, 81);
        let selected = prepare(&store, entry, &reference);
        let id = selected["request"]["id"].as_str().unwrap();
        let binding = selected["request"]["binding"].as_str().unwrap();
        let source = reply(&selected["request"]).submission.author;
        let closed = CancellationToken::new();
        closed.cancel();
        assert!(
            store
                .interaction_matrix_claim(100, entry, id, binding, &source, &closed)
                .is_err()
        );
        let open = CancellationToken::new();
        assert!(
            store
                .interaction_matrix_claim(100, entry, id, binding, &source, &open)
                .unwrap()
        );
        assert!(
            !store
                .interaction_matrix_claim(100, entry, id, binding, &source, &open)
                .unwrap()
        );
        assert_eq!(
            store.interaction_matrix_status(100, entry, id).unwrap()["phase"],
            "submitting"
        );
        store.interaction_matrix_uncertain(100, entry, id).unwrap();
        drop(store);
        let reopened =
            Store::open(file.path(), &[100, 101], &super::super::tests::defaults()).unwrap();
        assert_eq!(
            reopened.interaction_matrix_status(100, entry, id).unwrap()["phase"],
            "submission_uncertain"
        );
        assert!(
            !reopened
                .interaction_matrix_claim(100, entry, id, binding, &source, &open)
                .unwrap()
        );
        let retained = reopened.interaction_matrix_status(100, entry, id).unwrap();
        assert_eq!(
            retained["claimed_source"],
            serde_json::to_value(&source).unwrap()
        );
        let mut other = source.clone();
        other.embodiment_id = "new-owner-body".into();
        assert!(
            reopened
                .interaction_matrix_claim(100, entry, id, binding, &other, &open)
                .is_err()
        );
    }

    #[test]
    fn technical_outcome_binds_source_and_cannot_erase_an_early_reply() {
        let (_file, store, entry) = setup();
        let selected = prepare(&store, entry, &original(&store, entry, 82));
        let id = selected["request"]["id"].as_str().unwrap();
        let binding = selected["request"]["binding"].as_str().unwrap();
        let source = reply(&selected["request"]).submission.author;
        store
            .interaction_matrix_claim(100, entry, id, binding, &source, &CancellationToken::new())
            .unwrap();
        let mut response = reply(&selected["request"]);
        response.submission.send_id = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("telecodex.matrix/request:{id}").as_bytes(),
        )
        .to_string();
        response.submission.thread_id = id.to_owned();
        let source = response.submission.author.clone();
        let mut early = response.clone();
        early.submission.author.embodiment_id = "wrong-early-source".into();
        assert!(store.interaction_matrix_return(100, entry, &early).is_err());
        early = response.clone();
        early.submission.send_id = Uuid::now_v7().to_string();
        assert!(store.interaction_matrix_return(100, entry, &early).is_err());
        early = response.clone();
        early.submission.thread_id = Uuid::now_v7().to_string();
        assert!(store.interaction_matrix_return(100, entry, &early).is_err());
        let mut wrong = response.submission.clone();
        wrong.author.embodiment_id = "another-body".into();
        assert!(
            store
                .interaction_matrix_submitted(100, entry, id, binding, &source, &wrong)
                .is_err()
        );
        assert!(
            store
                .interaction_matrix_submitted(
                    100,
                    entry,
                    id,
                    "changed",
                    &source,
                    &response.submission
                )
                .is_err()
        );
        store
            .interaction_matrix_return(100, entry, &response)
            .unwrap();
        let submitted = store
            .interaction_matrix_submitted(100, entry, id, binding, &source, &response.submission)
            .unwrap();
        assert_eq!(submitted["phase"], "reply_received");
        store.interaction_matrix_uncertain(100, entry, id).unwrap();
        let late = store
            .interaction_matrix_submitted(100, entry, id, binding, &source, &response.submission)
            .unwrap();
        assert_eq!(late["phase"], "reply_received");
        assert_eq!(late["results"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn direct_receipt_leaves_the_first_matrix_selection_available() {
        let (_file, store, entry) = setup();
        let reference = original(&store, entry, 27);
        let (mut source, _) = store
            .interaction_entry_original(entry, 100, "entry-native", &reference, "telegram:fixture")
            .unwrap();
        {
            let conn = store.conn.lock().unwrap();
            super::super::interaction::retain_direct_parent_on(
                &conn,
                &source,
                entry,
                &store.instance_id,
            )
            .unwrap();
        }
        let target = store
            .ensure_session(
                SessionKey::new(100, Some(7)),
                100,
                &super::super::tests::defaults(),
            )
            .unwrap();
        store
            .set_session_codex_thread(target.key, "local-target")
            .unwrap();
        source.target_sessions = vec![target.id];
        assert_eq!(prepare(&store, entry, &reference)["new_request"], true);
        assert!(
            store
                .interaction_admit(&source, target.key, RequestRelation::New)
                .is_err()
        );
    }

    #[test]
    fn selected_original_return_binding_and_native_identity_are_not_model_rewrites() {
        let (_file, store, entry) = setup();
        let reference = original(&store, entry, 20);
        let result = prepare(&store, entry, &reference);
        let request = &result["request"];
        assert_eq!(
            request["original"]["text"],
            "The exact retained question 20"
        );
        assert_eq!(
            request["original"]["origin"],
            json!({"chat_id":100,"thread_id":1,"message_id":20})
        );
        assert_eq!(result["phase"], "awaiting_execution");
        assert_eq!(result["current"], true);
        assert_eq!(prepare(&store, entry, &reference)["new_request"], false);
        assert!(
            store
                .interaction_matrix_prepare(
                    entry,
                    100,
                    "entry-native",
                    &reference,
                    "telegram:fixture",
                    "Other",
                    &MatrixDestination::Being {
                        being_ref: format!("dm:being:v1:{}", "C".repeat(43))
                    },
                    RequestRelation::New,
                    &CancellationToken::new()
                )
                .is_err()
        );
        assert!(
            store
                .interaction_entry_original(
                    entry,
                    100,
                    "entry-native",
                    &reference,
                    "telegram:fixture"
                )
                .is_err()
        );
        let callback = reply(request);
        let received = store
            .interaction_matrix_return(100, entry, &callback)
            .unwrap();
        assert_eq!(received["results"][0]["result"]["text"], callback.text);
        store
            .interaction_matrix_return(100, entry, &callback)
            .unwrap();
        let mut changed = callback.clone();
        changed.text = "Different bytes under the same SDK event".into();
        assert!(
            store
                .interaction_matrix_return(100, entry, &changed)
                .is_err()
        );
        assert_eq!(
            store
                .interaction_matrix_status(100, entry, &callback.request)
                .unwrap()["results"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    #[test]
    fn raced_telegram_creation_and_renamed_channel_cannot_reselect_original() {
        let (_file, store, entry) = setup();
        let reference = original(&store, entry, 26);
        // Creation's preliminary read succeeds before its awaited context work.
        store
            .interaction_entry_original(entry, 100, "entry-native", &reference, "")
            .unwrap();
        let selected = prepare(&store, entry, &reference);
        // Its actual transaction must see the intervening Matrix reservation.
        assert!(
            store
                .interaction_prepare_creation(
                    entry,
                    100,
                    "entry-native",
                    reference.clone(),
                    "Other",
                    "Independent work",
                    &json!({}),
                    &CancellationToken::new()
                )
                .is_err()
        );
        assert!(
            store
                .interaction_creation_for_input(entry, 100, reference.clone())
                .is_err()
        );
        let retained = store
            .interaction_matrix_prepare(
                entry,
                100,
                "entry-native",
                &reference,
                "telegram:renamed",
                "SelectedPeer",
                &destination(),
                RequestRelation::New,
                &CancellationToken::new(),
            )
            .unwrap();
        assert_eq!(retained["request"], selected["request"]);
        assert_eq!(retained["new_request"], false);
    }

    #[test]
    fn selection_before_native_ack_preserves_disposition_and_external_cursor() {
        use super::super::conversation_inputs::ConversationInputEvent as E;
        let (_file, store, entry) = setup();
        original(&store, entry, 27);
        let local: i64 = store
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT max(id) FROM turns", [], |r| r.get(0))
            .unwrap();
        let binding = store.conversation_input_page(100, entry, 0, false).unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        let id = Uuid::now_v7().to_string();
        store
            .conversation_input_capture(100, entry, &binding, &id, "Exact browser original")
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
        let selected = prepare(&store, entry, &InputReference::Conversation(id.clone()));
        assert_eq!(
            store
                .conversation_input_event(100, &id, E::Accepted { local_turn: local })
                .unwrap()
                .phase,
            "matrix_requested"
        );
        let callback = reply(&selected["request"]);
        store
            .interaction_matrix_return(100, entry, &callback)
            .unwrap();
        let page = store
            .interaction_presentation_page_matrix(100, entry, 0, 0, Some(0), false)
            .unwrap();
        assert_eq!(page["items"][0]["kind"], "matrix_result");
        let cursor = page["cursor"]["matrix"].as_i64().unwrap();
        assert!(cursor > 0);
        assert_eq!(
            store
                .interaction_presentation_page_matrix(100, entry, 0, 0, Some(cursor), false)
                .unwrap()["items"],
            json!([])
        );
        assert_eq!(
            store
                .interaction_presentation_page_matrix(100, entry, 0, 0, None, false)
                .unwrap()["items"],
            json!([])
        );
    }

    #[test]
    fn oversized_serialized_context_leaves_original_available() {
        use super::super::conversation_inputs::ConversationInputEvent as E;
        let (_file, store, entry) = setup();
        original(&store, entry, 28);
        let local: i64 = store
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT max(id) FROM turns", [], |r| r.get(0))
            .unwrap();
        let binding = store
            .interaction_presentation_list(100, entry, 0, 0)
            .unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        let capture = |text: &str| {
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
            id
        };
        let first = capture(&"a".repeat(10000));
        let selected = prepare(&store, entry, &InputReference::Conversation(first));
        let second = capture(&"b".repeat(6000));
        assert!(
            store
                .interaction_matrix_prepare(
                    entry,
                    100,
                    "entry-native",
                    &InputReference::Conversation(second.clone()),
                    "telegram:fixture",
                    "SelectedPeer",
                    &destination(),
                    RequestRelation::Amends(vec![
                        selected["request"]["id"].as_str().unwrap().into()
                    ]),
                    &CancellationToken::new()
                )
                .is_err()
        );
        assert_eq!(
            store
                .conversation_input_read(100, entry, &second)
                .unwrap()
                .phase,
            "accepted"
        );
        let escaped = capture(&format!("x{}", "\t".repeat(8000)));
        assert!(
            store
                .interaction_matrix_prepare(
                    entry,
                    100,
                    "entry-native",
                    &InputReference::Conversation(escaped.clone()),
                    "telegram:fixture",
                    "SelectedPeer",
                    &destination(),
                    RequestRelation::New,
                    &CancellationToken::new()
                )
                .is_err()
        );
        assert_eq!(
            store
                .conversation_input_read(100, entry, &escaped)
                .unwrap()
                .phase,
            "accepted"
        );
        let count: i64 = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM interaction_matrix_requests",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn ownership_closed_selection_and_renewal_keep_history_without_readdressing() {
        let (_file, store, entry) = setup();
        let reference = original(&store, entry, 21);
        let closed = CancellationToken::new();
        closed.cancel();
        assert!(
            store
                .interaction_matrix_prepare(
                    entry,
                    100,
                    "entry-native",
                    &reference,
                    "telegram:fixture",
                    "SelectedPeer",
                    &destination(),
                    RequestRelation::New,
                    &closed
                )
                .is_err()
        );
        let selected = prepare(&store, entry, &reference);
        let id = selected["request"]["id"].as_str().unwrap();
        assert!(store.interaction_matrix_status(101, entry, id).is_err());
        store
            .set_session_codex_thread(entry, "renewed-native")
            .unwrap();
        let retained = store
            .interaction_matrix_prepare(
                entry,
                100,
                "renewed-native",
                &reference,
                "telegram:fixture",
                "SelectedPeer",
                &destination(),
                RequestRelation::New,
                &CancellationToken::new(),
            )
            .unwrap();
        assert_eq!(retained["request"], selected["request"]);
        assert_eq!(retained["current"], false);
        assert_eq!(retained["new_request"], false);
        // A late genuine reply is retained as historical evidence, not sent to
        // a replacement native turn or declared current by the changed binding.
        let callback = reply(&selected["request"]);
        assert_eq!(
            store
                .interaction_matrix_return(100, entry, &callback)
                .unwrap()["current"],
            false
        );
    }
    #[test]
    fn local_native_admission_and_crossbody_selection_are_mutually_exclusive() {
        let (_file, store, entry) = setup();
        let reference = original(&store, entry, 22);
        let worker = SessionKey::new(100, Some(7));
        let target = store
            .ensure_session(worker, 100, &super::super::tests::defaults())
            .unwrap();
        store
            .set_session_codex_thread(worker, "worker-native")
            .unwrap();
        let (mut source, _) = store
            .interaction_entry_original(entry, 100, "entry-native", &reference, "telegram:fixture")
            .unwrap();
        source.target_sessions = vec![target.id];
        let selected = prepare(&store, entry, &reference);
        assert!(
            store
                .interaction_admit(&source, worker, RequestRelation::New)
                .is_err()
        );
        assert_eq!(
            store
                .interaction_matrix_status(100, entry, selected["request"]["id"].as_str().unwrap())
                .unwrap()["phase"],
            "awaiting_execution"
        );
        let second = original(&store, entry, 23);
        let (mut local, _) = store
            .interaction_entry_original(entry, 100, "entry-native", &second, "telegram:fixture")
            .unwrap();
        local.target_sessions = vec![target.id];
        store
            .interaction_admit(&local, worker, RequestRelation::New)
            .unwrap();
        assert!(
            store
                .interaction_matrix_prepare(
                    entry,
                    100,
                    "entry-native",
                    &second,
                    "telegram:fixture",
                    "SelectedPeer",
                    &destination(),
                    RequestRelation::New,
                    &CancellationToken::new()
                )
                .is_err()
        );
    }
    #[test]
    fn explicit_corrections_keep_selected_parent_and_recipient_without_refilling_execution() {
        let (_file, store, entry) = setup();
        let reference = original(&store, entry, 24);
        let first = prepare(&store, entry, &reference);
        let correction = original(&store, entry, 25);
        let id = first["request"]["id"].as_str().unwrap().to_owned();
        let second = store
            .interaction_matrix_prepare(
                entry,
                100,
                "entry-native",
                &correction,
                "telegram:fixture",
                "SelectedPeer",
                &destination(),
                RequestRelation::Amends(vec![id.clone()]),
                &CancellationToken::new(),
            )
            .unwrap();
        assert_ne!(second["request"]["id"], first["request"]["id"]);
        assert_eq!(second["request"]["parents"][0]["request"], id);
        assert_eq!(
            second["request"]["parents"][0]["text"],
            "The exact retained question 24"
        );
        let mut bad = reply(&second["request"]);
        bad.author.embodiment_id = "embodiment:unselected".into();
        assert!(store.interaction_matrix_return(100, entry, &bad).is_err());
        assert_eq!(
            store.interaction_matrix_status(100, entry, &id).unwrap()["phase"],
            "awaiting_execution"
        );
    }
}
