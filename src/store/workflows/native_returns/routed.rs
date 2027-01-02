//! Bounded native-return metadata lives beside its existing canonical source.
//! It does not declare a workflow or create another task/input/queue.
use super::*;

const MAX_ROUTED_METADATA_BYTES: usize = 16 * 1024;
const MAX_QUESTION_VERSIONS: usize = 4;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RoutedParent {
    pub human: i64,
    pub entry: SessionKey,
    pub native: String,
    pub binding: String,
    pub epoch: String,
    pub original: InputReference,
    pub channel: String,
    pub original_revision: String,
    pub source: String,
    pub expires_at: String,
    pub returns: Vec<WorkflowReturn>,
}

fn location(source: &str) -> Result<(&'static str, &str)> {
    if let Some(id) = source.strip_prefix("delivery:") {
        Ok(("interaction_deliveries", id))
    } else if let Some(id) = source.strip_prefix("question:") {
        Ok(("human_interactions", id))
    } else {
        bail!("Unknown routed return source")
    }
}
pub(super) fn load_source(conn: &Connection, source: &str) -> Result<Option<ReturnContext>> {
    let (table, id) = location(source)?;
    let raw: Option<String> = conn
        .query_row(
            &format!("SELECT native_return FROM {table} WHERE id=?1"),
            [id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    raw.map(|raw| {
        let parent: RoutedParent = serde_json::from_str(&raw)?;
        anyhow::ensure!(
            parent.source == source && parent.returns.len() <= MAX_QUESTION_VERSIONS,
            "Routed return binding changed"
        );
        Ok(ReturnContext::routed(parent))
    })
    .transpose()
}
pub(super) fn load(conn: &Connection, id: &str) -> Result<Option<(ReturnContext, usize)>> {
    let source = if let Some(id) = id.strip_prefix("result:") {
        Some(format!("delivery:{id}"))
    } else {
        id.strip_prefix("question:")
            .and_then(|s| s.rsplit_once(':'))
            .map(|(id, _)| format!("question:{id}"))
    };
    let Some(source) = source else {
        return Ok(None);
    };
    let context = load_source(conn, &source)?.context("Routed return receipt missing")?;
    let index = context
        .native_returns
        .iter()
        .position(|r| r.id == id)
        .context("Routed return identity missing")?;
    Ok(Some((context, index)))
}
pub(super) fn save(
    conn: &Connection,
    parent: &RoutedParent,
    returns: &[WorkflowReturn],
) -> Result<()> {
    let (table, id) = location(&parent.source)?;
    let mut next = parent.clone();
    next.returns = returns.to_vec();
    let raw = serde_json::to_string(&next)?;
    anyhow::ensure!(
        raw.len() <= MAX_ROUTED_METADATA_BYTES && returns.len() <= MAX_QUESTION_VERSIONS,
        "Routed return metadata capacity reached"
    );
    anyhow::ensure!(
        conn.execute(
            &format!("UPDATE {table} SET native_return=?2 WHERE id=?1"),
            params![id, raw]
        )? == 1,
        "Routed source disappeared"
    );
    Ok(())
}

/// Use the same visible canonical result and the same owned question reader.
/// Carrier phase, artifact availability and playback are not source revisions.
fn evidence(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    source: &str,
) -> Result<Option<Value>> {
    if source.starts_with("delivery:") {
        let Some(value) = super::super::super::presentation::source_on(conn, human, entry, source)?
        else {
            return Ok(None);
        };
        if value["kind"] != "worker_result"
            || value["completed"] != true
            || value["current"] != true
            || value["correction_pending"] != false
            || value["native_binding_current"] != true
        {
            return Ok(None);
        }
        let mut frozen = json!({"kind":"canonical_result","id":source,"result":value["result_id"],"target":value["target"],"requests_revision":digest(&value["request_ids"])?,"text_sha256":value["text_sha256"],"entry_binding":value["entry_binding"],"native":value["result_native"],"completed":true,"current":true});
        frozen["revision"] = json!(digest(&frozen)?);
        frozen["preview"] = json!(
            value["text"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(180)
                .collect::<String>()
        );
        Ok(Some(frozen))
    } else if let Some(id) = source.strip_prefix("question:") {
        let question =
            match super::super::super::conversation_requests::read_on(conn, human, entry, id) {
                Ok(question) => question,
                Err(error)
                    if error
                        .downcast_ref::<rusqlite::Error>()
                        .is_some_and(|e| matches!(e, rusqlite::Error::QueryReturnedNoRows)) =>
                {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            };
        let running: bool = conn.query_row(
            "SELECT status='running' FROM turns WHERE id=?1",
            [question.item.local_turn],
            |r| r.get(0),
        )?;
        if question.key == entry
            || question.item.state != "pending"
            || !running
            || question.item.source["kind"] != "question"
        {
            return Ok(None);
        }
        Ok(Some(
            json!({"kind":"native_question","id":source,"revision":question.capture_version,"target":question.key,"local_turn":question.item.local_turn,"native":question.item.native_thread,"preview":question.item.title.chars().take(180).collect::<String>(),"current":true}),
        ))
    } else {
        Ok(None)
    }
}
pub(super) fn current(
    conn: &Connection,
    parent: &RoutedParent,
    receipt: &WorkflowReturn,
    admission: bool,
) -> Result<bool> {
    let (session, native) =
        super::super::super::presentation::entry_on(conn, parent.human, parent.entry)?;
    if native != parent.native
        || super::super::super::presentation::entry_binding(
            conn,
            parent.human,
            parent.entry,
            session,
        )? != parent.binding
        || super::super::super::stopping::admission_epoch_on(conn, parent.entry)? != parent.epoch
        || super::super::super::stopping::fenced_on(conn, parent.entry)?
        || super::super::super::maintenance_writer_held_on(conn, parent.entry)?
        || chrono::DateTime::parse_from_rfc3339(&parent.expires_at)? <= Utc::now()
        || admission && receipt.reported_revision.is_some()
    {
        return Ok(false);
    }
    let (original, _) = super::super::super::dialogue::original_owned_on(
        conn,
        parent.entry,
        parent.human,
        &parent.native,
        &parent.original,
        &parent.channel,
        false,
    )?;
    if digest(&original)? != parent.original_revision {
        return Ok(false);
    }
    Ok(evidence(conn, parent.human, parent.entry, &parent.source)?
        .is_some_and(|value| value == receipt.envelope["source"]))
}

pub(super) fn retained(
    conn: &Connection,
    human: Option<i64>,
    entry: Option<SessionKey>,
    pending_only: bool,
) -> Result<Vec<ReturnContext>> {
    let mut contexts = vec![];
    for (table, owner) in [
        ("interaction_deliveries", "human_id"),
        ("human_interactions", "requester"),
    ] {
        let mut query=conn.prepare(&format!("SELECT native_return FROM {table} WHERE native_return IS NOT NULL AND EXISTS(SELECT 1 FROM json_each(native_return,'$.returns') r WHERE json_extract(r.value,'$.phase') IN ('reserved','submitting','retained_unsent','accepted_uncollected')) AND (?1 IS NULL OR {owner}=?1) AND (?2 IS NULL OR (json_extract(native_return,'$.entry.chat_id')=?2 AND json_extract(native_return,'$.entry.thread_id')=?3)) AND (?4=0 OR (julianday(json_extract(native_return,'$.expires_at'))>julianday('now') AND EXISTS(SELECT 1 FROM json_each(native_return,'$.returns') r WHERE json_extract(r.value,'$.phase')='retained_unsent'))) ORDER BY rowid LIMIT CASE WHEN ?4 THEN 16 ELSE 256 END"))?;
        for raw in query.query_map(
            params![
                human,
                entry.map(|e| e.chat_id),
                entry.map(|e| e.thread_id),
                pending_only
            ],
            |r| r.get::<_, String>(0),
        )? {
            contexts.push(ReturnContext::routed(serde_json::from_str(&raw?)?));
        }
    }
    Ok(contexts)
}

impl Store {
    pub(in crate::store) fn init_native_routed_returns(&self) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        for (table, owner) in [
            ("interaction_deliveries", "human_id"),
            ("human_interactions", "requester"),
        ] {
            add_column_if_missing(&conn, table, "native_return", "TEXT")?;
            conn.execute_batch(&format!("CREATE INDEX IF NOT EXISTS native_return_{table}_scope ON {table}({owner},json_extract(native_return,'$.entry.chat_id'),json_extract(native_return,'$.entry.thread_id'),json_extract(native_return,'$.expires_at')) WHERE native_return IS NOT NULL;"))?;
        }
        let tx = conn.transaction()?;
        for mut context in retained(&tx, None, None, false)? {
            for r in &mut context.native_returns {
                if r.instance != self.instance_id {
                    r.phase = match r.phase.as_str() {
                        "reserved" => "retained_unsent",
                        "submitting" => "uncertain",
                        other => other,
                    }
                    .into();
                }
                if r.phase == "retained_unsent" && r.retry_after.is_none() {
                    r.retry_after =
                        retry_delay(r.attempts).map(|delay| Utc::now().timestamp() + delay);
                }
            }
            for index in 0..context.native_returns.len() {
                if context.native_returns[index].phase == "accepted_uncollected" {
                    detached_on(&tx, &mut context, index)?;
                }
            }
            save_on(&tx, &context)?;
        }
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn native_routed_source(
        &self,
        human: i64,
        entry: SessionKey,
        native: &str,
        id: &str,
        revision: &str,
        offset: usize,
    ) -> Result<Value> {
        anyhow::ensure!(offset <= 1_000_000, "Source offset exceeds bound");
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (context, index) = selected_on(&conn, id)?;
        anyhow::ensure!(
            context.human == human
                && context.entry == entry
                && context.native == native
                && current_on(&conn, &context, index, false)?,
            "Routed source no longer current for this entry"
        );
        let r = &context.native_returns[index];
        anyhow::ensure!(
            r.envelope["revision"].as_str() == Some(revision),
            "Routed source revision changed"
        );
        let ReturnParent::Routed(parent) = &context.parent else {
            bail!("Use workflow_result for this retained workflow source");
        };
        let text = if parent.source.starts_with("delivery:") {
            super::super::super::presentation::source_on(&conn, human, entry, &parent.source)?
                .context("Source unavailable")?["text"]
                .as_str()
                .context("Source text unavailable")?
                .to_owned()
        } else {
            let question = super::super::super::conversation_requests::read_on(
                &conn,
                human,
                entry,
                parent.source.trim_start_matches("question:"),
            )?;
            let index = question.item.source["conversationIndex"]
                .as_u64()
                .unwrap_or(0) as usize;
            serde_json::to_string(&question.item.source["request"]["questions"][index])?
        };
        let chars = text.chars().count();
        anyhow::ensure!(
            offset < chars || offset == 0 && chars == 0,
            "Source offset outside body"
        );
        let part: String = text.chars().skip(offset).take(1600).collect();
        let end = offset + part.chars().count();
        Ok(
            json!({"return_id":id,"revision":revision,"source":r.envelope["source"],"text":part,"offset":offset,"next_offset":if end<chars {Some(end)}else{None},"internal_evidence":true,"publication_grant":false,"answer_allowed":false}),
        )
    }
    pub(crate) fn native_routed_reported(
        &self,
        human: i64,
        entry: SessionKey,
        native: &str,
        id: &str,
        revision: &str,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (mut context, index) = selected_on(&tx, id)?;
        anyhow::ensure!(
            matches!(&context.parent, ReturnParent::Routed(_))
                && context.human == human
                && context.entry == entry
                && context.native == native
                && current_on(&tx, &context, index, false)?
                && context.native_returns[index].envelope["revision"].as_str() == Some(revision),
            "Routed incorporation source changed"
        );
        context.native_returns[index].reported_revision = Some(revision.into());
        save_on(&tx, &context)?;
        tx.commit()?;
        Ok(())
    }
}
