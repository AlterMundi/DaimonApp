//! Retained bounded context-return legs of the workflow journal, not another
//! execution queue. Existing entry workers and native collection own execution.
use super::*;

mod context;
mod foreground;
mod routed;
use context::{ReturnContext, ReturnParent};

const MAX_RETURN_ATTEMPTS: u8 = 3;
fn first_attempt() -> u8 {
    1
}
fn retry_delay(attempts: u8) -> Option<i64> {
    match attempts {
        // None spent: a local fence refused it.
        0 | 1 => Some(2),
        2 => Some(5),
        _ => None,
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct WorkflowReturn {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub workflow: String,
    /// Set by server-owned attention admission or its retained workflow provenance.
    /// Ordinary independent human-authorized returns keep their existing policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_activation: Option<super::super::heartbeat::lanes::Activation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_revision: Option<String>,
    pub envelope: Value,
    pub phase: String,
    pub local: Option<i64>,
    #[serde(default)]
    pub collection_local: Option<i64>,
    pub native_turn: Option<String>,
    pub instance: String,
    #[serde(default = "first_attempt")]
    pub attempts: u8,
    #[serde(default)]
    pub retry_after: Option<i64>,
}
impl WorkflowReturn {
    pub(in crate::store) fn automatic_retry_exhausted(&self) -> bool {
        self.attempts >= MAX_RETURN_ATTEMPTS
    }
}
#[derive(Debug, Clone)]
pub(crate) struct ReturnDispatch {
    pub name: &'static str,
    pub id: String,
    pub attempts: u8,
    pub human: i64,
    pub entry: SessionKey,
    pub output: String,
    pub attention_generation: Option<u64>,
}
fn bind_on(conn: &Connection, local: i64, id: &str) -> Result<()> {
    let mut ids = bindings_on(conn, local)?;
    if id.starts_with("foreground:") {
        // Coalesce completed Live batch bindings within one long physical turn.
        // Keep the context-only lifetime bit even after its source IDs retire;
        // an empty list must not accidentally become a publication grant.
        conn.execute(
            "INSERT OR IGNORE INTO bot_state(key,value) VALUES(?1,'true')",
            [format!("foreground_context_local:{local}")],
        )?;
        let mut retained = Vec::new();
        for old in ids {
            let done = if let Some((w, i)) = foreground::load(conn, &old)? {
                w.native_returns[i].reported_revision.is_some()
                    && w.native_returns[i].phase.starts_with("accepted")
            } else {
                false
            };
            if !done {
                retained.push(old);
            }
        }
        ids = retained;
    }
    if ids.iter().any(|v| v == id) {
        return Ok(());
    }
    if ids.len() >= 32 {
        bail!("Workflow return execution bound exhausted");
    }
    ids.push(id.into());
    conn.execute("INSERT INTO bot_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![format!("workflow_return_local:{local}"),serde_json::to_string(&ids)?])?;
    Ok(())
}
fn detached_on(conn: &Connection, w: &mut ReturnContext, index: usize) -> Result<()> {
    if w.native_returns[index].collection_local.is_some() {
        return Ok(());
    }
    let Ok((session, native)) = owner_on(conn, w.human, w.entry) else {
        return Ok(());
    };
    if native != w.native {
        return Ok(());
    }
    // All receipts incorporated into one physical turn share one distinct
    // observation, so its canonical output freezes the entire source set.
    let receipt = &w.native_returns[index];
    if let Some(submission) = receipt.local {
        for id in bindings_on(conn, submission)? {
            if id == receipt.id {
                continue;
            }
            let (other, i) = match w.native_returns.iter().position(|r| r.id == id) {
                Some(i) => (w.clone(), i),
                None => selected_on(conn, &id)?,
            };
            let sibling = &other.native_returns[i];
            if other.human != w.human
                || other.entry != w.entry
                || other.native != w.native
                || sibling.native_turn != receipt.native_turn
            {
                continue;
            }
            if let Some(local) = sibling.collection_local {
                let open: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM turns t JOIN native_collections n ON n.local_turn=t.id WHERE t.id=?1 AND t.status='observing' AND n.phase='open' AND n.anchor=?2)",params![local,receipt.native_turn],|r|r.get(0))?;
                if open {
                    bind_on(conn, local, &receipt.id)?;
                    w.native_returns[index].collection_local = Some(local);
                    return Ok(());
                }
            }
        }
    }
    let request = TurnRequest {
        session_key: w.entry,
        from_user_id: w.human,
        prompt: String::new(),
        review_mode: None,
    };
    let local = crate::store::record_turn_started_on(conn, session, &request, None)?;
    let live = current_on(conn, w, index, false)?;
    conn.execute(
        "UPDATE turns SET status=?3,native_thread_id=?2,completed_at=?4 WHERE id=?1",
        params![
            local,
            w.native,
            if live {
                "observing"
            } else {
                "observation_retired"
            },
            if live { None } else { Some(now_string()) }
        ],
    )?;
    bind_on(conn, local, &w.native_returns[index].id)?;
    let physical = w.native_returns[index]
        .native_turn
        .as_deref()
        .context("Detached ACK identity missing")?;
    conn.execute("INSERT INTO native_collections(local_turn,anchor,first_turn,phase,detail) VALUES(?1,?2,?2,?3,'Exact acknowledged workflow return; no input replay')",params![local,physical,if current_on(conn,w,index,false)? {"open"} else {"retired"}])?;
    w.native_returns[index].collection_local = Some(local);
    Ok(())
}
fn bindings_on(conn: &Connection, local: i64) -> Result<Vec<String>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM bot_state WHERE key=?",
            [format!("workflow_return_local:{local}")],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw
        .map(|s| serde_json::from_str(&s))
        .transpose()?
        .unwrap_or_default())
}
fn selected_on(conn: &Connection, id: &str) -> Result<(ReturnContext, usize)> {
    if let Some((parent, index)) = super::super::heartbeat::producer::load_return(conn, id)? {
        return Ok((ReturnContext::heartbeat(parent), index));
    }
    if let Some(selected) = foreground::load(conn, id)? {
        return Ok(selected);
    }
    if let Some(selected) = routed::load(conn, id)? {
        return Ok(selected);
    }
    let raw:String=conn.query_row("SELECT doc FROM interaction_workflows w WHERE EXISTS(SELECT 1 FROM json_each(w.doc,'$.native_returns') r WHERE json_extract(r.value,'$.id')=?1)",[id],|r|r.get(0))?;
    let w: Workflow = serde_json::from_str(&raw)?;
    let index = w
        .native_returns
        .iter()
        .position(|r| r.id == id)
        .context("Missing workflow return")?;
    Ok((ReturnContext::workflow(w), index))
}
fn current_on(
    conn: &Connection,
    context: &ReturnContext,
    index: usize,
    admission: bool,
) -> Result<bool> {
    let r = &context.native_returns[index];
    if admission
        && let Some(generation) = r.attention_generation
        && !super::super::heartbeat::generation_current_on(
            conn,
            context.human,
            context.entry,
            generation,
        )?
    {
        return Ok(false);
    }
    if admission && r.attention_generation.is_some() {
        let Some(activation) = r.attention_activation.as_ref() else {
            return Ok(false);
        };
        if !super::super::heartbeat::lanes::current_on(
            conn,
            context.human,
            context.entry,
            activation,
        )? {
            return Ok(false);
        }
    }
    match &context.parent {
        ReturnParent::Heartbeat(parent) => {
            super::super::heartbeat::producer::current(conn, parent, r, admission)
        }
        ReturnParent::Foreground(parent) => foreground::current(conn, parent, r, admission),
        ReturnParent::Routed(parent) => routed::current(conn, parent, r, admission),
        ReturnParent::Workflow(w) => {
            if admission
                && (w.phase != "active"
                    || w.reported
                        .iter()
                        .any(|v| v.as_deref() == r.envelope["revision"].as_str()))
            {
                return Ok(false);
            }
            if !matches!(w.phase.as_str(), "active" | "completed")
                || (w.phase == "completed" && r.envelope["reason"] != "integration_required")
            {
                return Ok(false);
            }
            let mut current = w.clone();
            current.phase = "active".into();
            current.reported.fill(None);
            Ok(attention_on(conn, &current)?
                .iter()
                .any(|event| event["revision"] == r.envelope["revision"]))
        }
    }
}
fn save_on(conn: &Connection, context: &ReturnContext) -> Result<()> {
    match &context.parent {
        ReturnParent::Heartbeat(parent) => {
            super::super::heartbeat::producer::save_returns(conn, parent, &context.native_returns)
        }
        ReturnParent::Foreground(parent) => foreground::save(conn, parent, &context.native_returns),
        ReturnParent::Routed(parent) => routed::save(conn, parent, &context.native_returns),
        ReturnParent::Workflow(w) => {
            let mut current = w.clone();
            current.native_returns = context.native_returns.clone();
            super::save_on(conn, &current)
        }
    }
}
fn original_here_on(conn: &Connection, local: i64) -> Result<bool> {
    Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM conversation_inputs c WHERE c.local_turn=?1 AND c.phase='accepted') OR EXISTS(SELECT 1 FROM incoming_updates i WHERE i.turn_id=?1 AND i.status IN ('started','settled','steering'))",[local],|r|r.get(0))?)
}
fn human_before_on(conn: &Connection, local: i64, physical: &str) -> Result<bool> {
    // A replacement keeps the publication lifetime of this exact physical turn.
    // Its own bookkeeping prompt is not a native human input. Existing real
    // human/goal execution lifetimes and later accepted originals remain usable.
    Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM native_collections n JOIN turns old ON old.id=n.local_turn JOIN turns current ON current.id=?1 LEFT JOIN bot_state b ON b.key='collector_attachment:'||old.id WHERE old.id<?1 AND n.first_turn=?2 AND old.session_id=current.session_id AND old.native_thread_id=current.native_thread_id AND old.from_user_id=current.from_user_id AND ((old.prompt!='' AND b.key IS NULL) OR json_extract(b.value,'$.native_return_human')=1 OR EXISTS(SELECT 1 FROM conversation_inputs c WHERE c.local_turn=old.id AND c.phase='accepted') OR EXISTS(SELECT 1 FROM incoming_updates i WHERE i.turn_id=old.id AND i.status IN ('started','settled','steering'))))",params![local,physical],|r|r.get(0))?)
}
fn later_human_on(conn: &Connection, local: i64) -> Result<bool> {
    if original_here_on(conn, local)? {
        return Ok(true);
    }
    let attachment: Option<String> = conn
        .query_row(
            "SELECT value FROM bot_state WHERE key=?1",
            [format!("collector_attachment:{local}")],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(raw) = attachment {
        let value: Value = serde_json::from_str(&raw)?;
        if let Some(human) = value["native_return_human"].as_bool() {
            return Ok(human);
        }
        return human_before_on(
            conn,
            local,
            value["native_turn"]
                .as_str()
                .context("Collector physical identity missing")?,
        );
    }
    let prompt: String = conn.query_row("SELECT prompt FROM turns WHERE id=?1", [local], |r| {
        r.get(0)
    })?;
    Ok(!prompt.is_empty())
}

pub(in crate::store) fn only_on(conn: &Connection, local: i64) -> Result<bool> {
    Ok(
        (!bindings_on(conn, local)?.is_empty() || foreground_on(conn, local)?)
            && !later_human_on(conn, local)?,
    )
}
fn foreground_on(conn: &Connection, local: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_state WHERE key=?1)",
        [format!("foreground_context_local:{local}")],
        |r| r.get(0),
    )?)
}
pub(in crate::store) fn visible_on(conn: &Connection, local: i64) -> Result<bool> {
    Ok(publication_sources_on(conn, local)?.is_none_or(|ids| !ids.is_empty()))
}
fn publication_sources_on(conn: &Connection, local: i64) -> Result<Option<Vec<String>>> {
    associated_sources_on(conn, local, true)
}
/// Freeze return association independently of the human presentation lifetime.
/// These IDs identify internal evidence; they never grant or restrict audience.
pub(in crate::store) fn return_sources_on(conn: &Connection, local: i64) -> Result<Vec<String>> {
    Ok(associated_sources_on(conn, local, false)?.unwrap_or_default())
}
fn associated_sources_on(
    conn: &Connection,
    local: i64,
    respect_human: bool,
) -> Result<Option<Vec<String>>> {
    let bindings = bindings_on(conn, local)?;
    if (bindings.is_empty() && !foreground_on(conn, local)?)
        || respect_human && later_human_on(conn, local)?
    {
        return Ok(None);
    }
    let mut sources = Vec::new();
    for id in &bindings {
        let (w, index) = selected_on(conn, id)?;
        if matches!(w.parent, ReturnParent::Foreground(_)) {
            // Context never contributes a publication grant or a negative
            // fence against an independently admitted human/work source.
            continue;
        }
        let r = &w.native_returns[index];
        if r.collection_local
            .map_or(r.local != Some(local), |owner| owner != local)
        {
            continue;
        }
        match r.phase.as_str() {
            "reserved" | "retained_unsent" | "rejected" => continue,
            _ => {}
        }
        let superseded = w
            .native_returns
            .iter()
            .enumerate()
            .any(|(other_index, other)| {
                other.id != r.id
                    && other.envelope["slot"] == r.envelope["slot"]
                    && bindings.contains(&other.id)
                    && other.collection_local.is_none_or(|owner| owner == local)
                    && matches!(other.phase.as_str(), "accepted" | "accepted_reconciled")
                    && w.reported(other_index) == other.envelope["revision"].as_str()
                    && current_on(conn, &w, other_index, false).unwrap_or(false)
            });
        if superseded {
            continue;
        }
        match r.phase.as_str() {
            "accepted" | "accepted_reconciled" if current_on(conn, &w, index, false)? => {
                sources.push(id.clone())
            }
            // Native output has no per-input causal attribution. A stale or
            // possibly incorporated sibling cannot borrow another offer's grant.
            _ => return Ok(Some(Vec::new())),
        }
    }
    Ok(Some(sources))
}
/// Freeze whether a new canonical item has the selected workflow's publication
/// authority. Old items keep history; no later binding can widen an internal item.
pub(in crate::store) fn publication_on(conn: &Connection, local: i64) -> Result<Option<String>> {
    Ok(match publication_sources_on(conn, local)? {
        None => None,
        Some(ids) if ids.is_empty() => Some("workflow-internal".into()),
        Some(ids) => {
            let routed = ids
                .iter()
                .any(|id| id.starts_with("result:") || id.starts_with("question:"));
            Some(format!(
                "{}{}",
                if routed {
                    "native-public-set:"
                } else {
                    "workflow-public-set:"
                },
                serde_json::to_string(&ids)?
            ))
        }
    })
}
pub(in crate::store) fn source_current_on(conn: &Connection, id: &str) -> Result<bool> {
    let (w, index) = selected_on(conn, id)?;
    current_on(conn, &w, index, false)
}

fn recover_contexts_on(
    tx: &Connection,
    instance: &str,
    contexts: Vec<ReturnContext>,
    moved: bool,
) -> Result<Vec<ReturnDispatch>> {
    let mut selected = vec![];
    let now = Utc::now().timestamp();
    for mut w in contexts {
        if let ReturnParent::Heartbeat(parent) = &w.parent
            && super::super::heartbeat::producer::local_fence_on(tx, parent, moved)?
        {
            continue;
        }
        for index in 0..w.native_returns.len() {
            let r = &w.native_returns[index];
            let mut owner_retry = false;
            let mut most = 4;
            if r.phase != "retained_unsent" {
                continue;
            }
            if let ReturnParent::Heartbeat(parent) = &w.parent {
                // Only with proof that nothing was sent, and one at a time: its
                // turn needs an idle conversation. One out of attempts is not
                // tried again: its lane retires it and offers its sources.
                most = 1;
                if !super::super::heartbeat::producer::proven_unsent_on(tx, &parent.native, r)? {
                    continue;
                }
                owner_retry = super::super::heartbeat::producer::owner_window_retry_on(tx, r)?;
                if !owner_retry && r.retry_after.is_none() {
                    w.native_returns[index].retry_after =
                        retry_delay(r.attempts).map(|seconds| now + seconds);
                    continue;
                }
            } else if r.attempts == 0 {
                continue;
            }
            if selected.len() >= most
                || (!owner_retry
                    && (r.automatic_retry_exhausted() || r.retry_after.is_none_or(|at| at > now)))
                || !current_on(tx, &w, index, true)?
            {
                continue;
            }
            let r = &mut w.native_returns[index];
            r.attempts += 1;
            r.phase = "reserved".into();
            r.instance = instance.to_owned();
            r.local = None;
            r.collection_local = None;
            r.native_turn = None;
            r.retry_after = None;
            let id = r.id.clone();
            let attempts = r.attempts;
            let output = w.output(index);
            selected.push(ReturnDispatch {
                name: w.name(),
                attempts,
                attention_generation: w.native_returns[index].attention_generation,
                id,
                human: w.human,
                entry: w.entry,
                output,
            });
        }
        save_on(tx, &w)?;
    }
    Ok(selected)
}

impl Store {
    pub(in crate::store) fn init_workflow_returns(&self) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let rows = {
            let mut q=tx.prepare("SELECT doc FROM interaction_workflows WHERE json_array_length(doc,'$.native_returns')>0")?;
            q.query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for raw in rows {
            let mut w = ReturnContext::workflow(serde_json::from_str(&raw)?);
            for r in &mut w.native_returns {
                if r.instance != self.instance_id {
                    r.phase = match r.phase.as_str() {
                        "reserved" => "retained_unsent",
                        "submitting" => "uncertain",
                        other => other,
                    }
                    .into();
                }
            }
            for r in &mut w.native_returns {
                if r.phase == "retained_unsent" && r.retry_after.is_none() {
                    r.retry_after =
                        retry_delay(r.attempts).map(|seconds| Utc::now().timestamp() + seconds);
                }
            }
            for index in 0..w.native_returns.len() {
                if w.native_returns[index].phase == "accepted_uncollected" {
                    detached_on(&tx, &mut w, index)?;
                }
            }
            save_on(&tx, &w)?;
        }
        tx.execute_batch("CREATE TRIGGER IF NOT EXISTS workflow_return_turn_deleted AFTER DELETE ON turns BEGIN DELETE FROM bot_state WHERE key='workflow_return_local:'||OLD.id; END;")?;
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn native_returns_recover_unsent(
        &self,
        human: i64,
        entry: SessionKey,
        workflows: bool,
        routed: bool,
    ) -> Result<Vec<ReturnDispatch>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let rows = if workflows {
            let mut q = tx.prepare("SELECT doc FROM interaction_workflows WHERE human_id=?1 AND entry_chat=?2 AND entry_topic=?3 AND phase='active' AND julianday(json_extract(doc,'$.plan.expires_at'))>julianday('now') AND EXISTS(SELECT 1 FROM json_each(doc,'$.native_returns') r WHERE json_extract(r.value,'$.phase')='retained_unsent') ORDER BY rowid LIMIT 16")?;
            q.query_map(params![human, entry.chat_id, entry.thread_id], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            Vec::new()
        };
        let mut contexts = rows
            .into_iter()
            .map(|raw| serde_json::from_str(&raw).map(ReturnContext::workflow))
            .collect::<serde_json::Result<Vec<_>>>()?;
        if routed {
            contexts.extend(routed::retained(&tx, Some(human), Some(entry), true)?);
        }
        contexts.extend(foreground::retained(&tx, human, entry)?);
        let selected = recover_contexts_on(&tx, &self.instance_id, contexts, self.moved(entry))?;
        tx.commit()?;
        Ok(selected)
    }
    pub(crate) fn heartbeat_returns_recover_unsent(
        &self,
        human: i64,
        entry: SessionKey,
    ) -> Result<Vec<ReturnDispatch>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let contexts = super::super::heartbeat::producer::retained(&tx, human, entry)?
            .into_iter()
            .map(ReturnContext::heartbeat)
            .collect();
        let selected = recover_contexts_on(&tx, &self.instance_id, contexts, self.moved(entry))?;
        tx.commit()?;
        Ok(selected)
    }
    pub(crate) fn workflow_native_outcome_attempt(
        &self,
        id: &str,
        attempt: u8,
        phase: &str,
        native_turn: Option<&str>,
    ) -> Result<()> {
        if !matches!(
            phase,
            "accepted" | "accepted_uncollected" | "rejected" | "uncertain" | "retained_unsent"
        ) {
            bail!("Invalid native return observation");
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (mut w, index) = selected_on(&tx, id)?;
        let r = &mut w.native_returns[index];
        if r.attempts != attempt {
            return Ok(());
        }
        if r.phase == "accepted_terminal_unreviewed" {
            super::super::heartbeat::producer::late_callback_on(&tx, id, phase, native_turn)?;
            tx.commit()?;
            return Ok(());
        }
        // A late startup callback cannot erase an acknowledged or observed terminal receipt.
        if r.phase.starts_with("accepted")
            || matches!(
                r.phase.as_str(),
                "attention_failed" | "attention_interrupted"
            )
            || (r.phase == "rejected" && phase != "rejected")
            // A superseded return was retired before any native write; a later
            // known-unsent or uncertain callback must not revive it for retry.
            || (r.phase == "retired_unsent" && !phase.starts_with("accepted"))
            // The owning path already proved this attempt never reached the
            // native boundary; a later generic "unknown" cannot refute it.
            || (r.phase == "retained_unsent" && phase == "uncertain")
        {
            return Ok(());
        }
        if phase.starts_with("accepted")
            && native_turn.is_none_or(|v| v.is_empty() || v.len() > 128)
        {
            bail!("Native return acknowledgment identity missing");
        }
        // A local failure before the native boundary is known unsent. The
        // caller need not infer submission from an unrelated execution error.
        r.phase = if phase == "uncertain" && r.phase == "reserved" {
            "retained_unsent"
        } else {
            phase
        }
        .into();
        r.native_turn = native_turn.map(str::to_owned);
        r.retry_after = if r.phase == "retained_unsent" {
            if let ReturnParent::Heartbeat(parent) = &w.parent {
                if super::super::heartbeat::producer::proven_unsent_on(&tx, &parent.native, r)? {
                    if super::super::heartbeat::producer::local_fence_on(
                        &tx,
                        parent,
                        self.moved(parent.entry),
                    )? {
                        // Refusal against a local fence does not spend an attempt.
                        r.attempts = r.attempts.saturating_sub(1);
                    }
                    retry_delay(r.attempts).map(|seconds| Utc::now().timestamp() + seconds)
                } else {
                    None
                }
            } else {
                retry_delay(r.attempts).map(|seconds| Utc::now().timestamp() + seconds)
            }
        } else {
            None
        };
        if phase == "accepted_uncollected" {
            detached_on(&tx, &mut w, index)?;
        }
        save_on(&tx, &w)?;
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn workflow_native_visible(&self, local: i64) -> Result<bool> {
        visible_on(&self.conn.lock().expect("store mutex poisoned"), local)
    }
}
