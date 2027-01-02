//! Retained creation intents and enrollment in the existing interaction registry.
use super::*;
use crate::interaction::{EmptyTopicProfile, InteractionConfig, Target};
#[cfg(test)]
use crate::interaction::{InputReference, ReturnRoute, SourceInput};
#[cfg(test)]
use anyhow::bail;
use serde_json::{Value, json};
#[cfg(test)]
use sha2::{Digest, Sha256};

#[derive(PartialEq, Eq)]
pub(crate) enum TelegramUpdateAdmission {
    Duplicate,
    Dispatch,
    HeldForTopic,
}

pub(super) fn empty_topic_profile_on(
    conn: &Connection,
    key: SessionKey,
    human: i64,
) -> Result<Option<EmptyTopicProfile>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT json_extract(c.doc,'$.context.empty_profile') FROM interaction_enrollments e
         JOIN interaction_creations c ON c.id=e.creation_id
         JOIN sessions s ON s.id=e.session_id
         WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND e.human_id=?3",
            params![key.chat_id, key.thread_id, human],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    raw.map(|value| serde_json::from_str(&value).map_err(Into::into))
        .transpose()
}

/// A title as a selector compares it: trimmed, runs of whitespace as one
/// space, without case.
/// The title a topic of this human shows (its catalog's, else its session's).
const TOPIC_TITLE: &str = "SELECT COALESCE(json_extract(b.value,'$.name.value'), s.session_title)
     FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
     LEFT JOIN bot_state b ON b.key='topic_catalog:'||s.chat_id||':'||s.thread_id
     WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1";

fn title_key(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn topic_selector(topic: i64, title: Option<String>) -> String {
    title
        .filter(|name| selectable_title(name))
        .unwrap_or_else(|| format!("t{topic}"))
}

/// A title can select its topic when it is one token that cannot impersonate a
/// stable tID selector or the owner-only entry alias. Matrix members are
/// selected live through matrix_request, which refuses a bare label shared
/// with a local topic.
fn selectable_title(name: &str) -> bool {
    !name.chars().any(char::is_whitespace) && selectable_whole_title(name)
}

/// The same rule for a whole title read as a selector, whose words may be
/// separated by spaces ("Wiggle Stash"): a string shaped like a stable
/// selector (`tN`) or the entry alias (`general`) is never read as a title,
/// also when no topic has that id (#1815 review).
fn selectable_whole_title(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.eq_ignore_ascii_case("general")
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '#' | '`' | '"' | '\'' | '<' | '>'))
        && name
            .strip_prefix('t')
            .or_else(|| name.strip_prefix('T'))
            .is_none_or(|value| value.parse::<i64>().is_err())
}

pub(super) fn creation_scope_for_update(
    conn: &Connection,
    update: &crate::telegram::Update,
) -> Result<(Option<String>, bool)> {
    let Some(message) = update
        .message
        .as_ref()
        .filter(|message| message.from.as_ref().is_some_and(|sender| !sender.is_bot))
    else {
        return Ok((None, false));
    };
    let Some(topic) = message.message_thread_id else {
        return Ok((None, false));
    };
    let id = conn.query_row(
        "SELECT id FROM interaction_creations
         WHERE topic=?1 AND COALESCE(json_extract(doc,'$.target_chat'),entry_chat)=?2
           AND (phase IN ('topic_known','retained_topic') OR (phase='ready' AND topic_release_ready=0))
           AND (json_extract(doc,'$.context.topic_workspace_root') IS NOT NULL
                OR json_extract(doc,'$.context.empty_profile') IS NOT NULL)",
        params![topic, message.chat.id], |r| r.get(0),
    ).optional()?;
    // What a person forwards is quoted: it is no Stop (#1930).
    let control = id.is_some()
        && update.forwarded_origin.is_none()
        && message
            .text
            .as_deref()
            .and_then(|text| crate::telegram::normalize_command(text, None))
            .is_some_and(|(command, _)| matches!(command.as_str(), "/stop" | "/interrupt"));
    Ok((id, control))
}

fn last_topic_on(conn: &Connection, chat: i64, reserved: &[i64]) -> Result<i64> {
    let last: i64 = conn.query_row(
        "SELECT MAX(value) FROM (SELECT 0 AS value UNION ALL SELECT thread_id FROM sessions WHERE chat_id=?1 UNION ALL SELECT topic FROM interaction_creations WHERE entry_chat=?1 AND topic IS NOT NULL)",
        [chat],
        |r| r.get(0),
    )?;
    Ok(last.max(reserved.iter().copied().max().unwrap_or(0)))
}

impl Store {
    pub(super) fn init_interaction_creation(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch("CREATE TABLE IF NOT EXISTS interaction_creations(id TEXT PRIMARY KEY,human_id INTEGER NOT NULL,entry_chat INTEGER NOT NULL,entry_topic INTEGER NOT NULL,input_update INTEGER NOT NULL,phase TEXT NOT NULL,doc TEXT NOT NULL,topic INTEGER,instance_id TEXT NOT NULL,UNIQUE(human_id,entry_chat,entry_topic,input_update));
        CREATE TABLE IF NOT EXISTS interaction_enrollments(human_id INTEGER NOT NULL,entry_chat INTEGER NOT NULL,entry_topic INTEGER NOT NULL,target_topic INTEGER NOT NULL,session_id INTEGER NOT NULL,name TEXT NOT NULL,creation_id TEXT NOT NULL UNIQUE REFERENCES interaction_creations(id),PRIMARY KEY(human_id,entry_chat,entry_topic,target_topic));")?;
        conn.execute_batch("CREATE TABLE IF NOT EXISTS interaction_creation_receipts(creation_id TEXT PRIMARY KEY REFERENCES interaction_creations(id),event_update INTEGER NOT NULL UNIQUE REFERENCES incoming_updates(update_id),chat_id INTEGER NOT NULL,topic_id INTEGER NOT NULL,bot_id INTEGER NOT NULL,payload_sha256 TEXT NOT NULL,UNIQUE(chat_id,topic_id));")?;
        add_column_if_missing(
            &conn,
            "interaction_creations",
            "topic_release_ready",
            "INTEGER NOT NULL DEFAULT 1",
        )?;
        add_column_if_missing(
            &conn,
            "interaction_creations",
            "topic_session_id",
            "INTEGER",
        )?;
        // The general interaction journal has already reconciled the prior
        // process's queued/submitting originals.
        conn.execute(
            "UPDATE interaction_creations SET topic_release_ready=1
            WHERE phase='ready' AND topic_release_ready=0 AND instance_id!=?1",
            [&self.instance_id],
        )?;
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS incoming_topic_creation_retained ON incoming_updates(
               json_extract(payload_json,'$.message.chat.id'),
               json_extract(payload_json,'$.message.message_thread_id'),update_id
             ) WHERE status='retained_creation';",
        )?;
        conn.execute("UPDATE interaction_creations SET phase=CASE phase WHEN 'prepared' THEN 'retained_unsent' WHEN 'creating_topic' THEN 'uncertain' ELSE 'retained_topic' END WHERE instance_id!=?1 AND phase IN ('prepared','creating_topic','topic_known')",[&self.instance_id])?;
        Ok(())
    }

    pub fn interaction_profile(&self, base: &InteractionConfig) -> Result<InteractionConfig> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        interaction_profile_on(&conn, base)
    }

    /// The targets a selector names: the profile's own selector (a stable
    /// `tID` or a one-token name), else a target's display title read whole,
    /// as `interaction_target_labels` shows it ("Wiggle Stash"): compared
    /// without case and with runs of spaces as one. A selector shaped like a
    /// stable `tN` or `general` is never read as a title, also when it
    /// resolves to nothing (`selectable_whole_title`). A title only selects
    /// among the profile's targets, so it grants nothing a stable selector
    /// would not; several targets with the same title are all returned (the
    /// caller asks to clarify).
    pub fn interaction_select(
        &self,
        cfg: &InteractionConfig,
        selector: &str,
    ) -> Result<Vec<SessionKey>> {
        let named = cfg.resolve(selector);
        let wanted = title_key(selector);
        if !named.is_empty() || !selectable_whole_title(&wanted) {
            return Ok(named);
        }
        Ok(self
            .interaction_target_labels(cfg)?
            .into_iter()
            .filter(|label| label["display_name"].as_str().map(title_key) == Some(wanted.clone()))
            .filter_map(|label| {
                let topic = label["stable_selector"]
                    .as_str()?
                    .strip_prefix('t')?
                    .parse()
                    .ok()?;
                cfg.target(topic)
            })
            .collect())
    }

    /// Whether the selector is the own title of the integrating entry's
    /// topic, compared as [`Store::interaction_select`] compares the
    /// targets'. Its stable name stays `general`.
    pub(crate) fn interaction_entry_titled(
        &self,
        cfg: &InteractionConfig,
        selector: &str,
    ) -> Result<bool> {
        let wanted = title_key(selector);
        if !selectable_whole_title(&wanted) {
            return Ok(false);
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        let entry = cfg.entry();
        let title: Option<String> = conn
            .query_row(
                TOPIC_TITLE,
                params![entry.chat_id, entry.thread_id, cfg.human_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        Ok(title.is_some_and(|title| title_key(&title) == wanted))
    }

    pub fn interaction_target_labels(&self, cfg: &InteractionConfig) -> Result<Vec<Value>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut title = conn.prepare_cached(TOPIC_TITLE)?;
        // Archived sessions stay routable for human input but are not offered.
        let archived = super::session_archive::archived_threads_on(&conn, cfg.chat_id)?;
        cfg.targets
            .iter()
            .filter(|target| !archived.contains(&target.topic_id))
            .map(|target| {
                let label: Option<String> = title
                    .query_row(params![cfg.chat_id, target.topic_id, cfg.human_id], |row| {
                        row.get(0)
                    })
                    .optional()?
                    .flatten();
                let display_name = label
                    .as_deref()
                    .map(str::trim)
                    .filter(|label| {
                        !label.is_empty()
                            && label.chars().count() <= 128
                            && !label.chars().any(char::is_control)
                    })
                    .unwrap_or(&target.name);
                let mut selection = json!({
                    "name": target.name,
                    "display_name": display_name,
                    "stable_selector": format!("t{}", target.topic_id)
                });
                if cfg.supports_visible_handoff(SessionKey::new(cfg.chat_id, Some(target.topic_id)))
                {
                    selection["visible_handoff"] = json!(true);
                }
                Ok(selection)
            })
            .collect()
    }

    /// Hold a known-unsent update in the existing Telegram journal while its
    /// confirmed topic is waiting for the workspace/session commit.
    pub(crate) fn begin_creation_aware_update(
        &self,
        update: &crate::telegram::Update,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let (id, control) = creation_scope_for_update(&tx, update)?;
        let retained = id.is_some() && !control;
        anyhow::ensure!(
            tx.execute(
                "UPDATE incoming_updates SET updated_at=?1,status=?2,
             topic_creation_id=COALESCE(?3,topic_creation_id),
             topic_creation_control=MAX(?4,topic_creation_control)
             WHERE update_id=?5 AND instance_id=?6 AND status='received' AND turn_id IS NULL",
                params![
                    now_string(),
                    if retained {
                        "retained_creation"
                    } else {
                        "processing"
                    },
                    id,
                    control,
                    update.update_id,
                    self.instance_id
                ],
            )? == 1,
            "Telegram update is not available for dispatch"
        );
        tx.commit()?;
        Ok(retained)
    }

    pub(crate) fn ready_creation_update_topics(&self) -> Result<Vec<SessionKey>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut statement = conn.prepare(
            "SELECT DISTINCT json_extract(i.payload_json,'$.message.chat.id'),
                             json_extract(i.payload_json,'$.message.message_thread_id')
             FROM incoming_updates i JOIN interaction_creations c ON c.id=i.topic_creation_id
             WHERE i.status='retained_creation' AND c.phase='ready' AND c.topic_release_ready=1",
        )?;
        let rows = statement.query_map([], |r| Ok(SessionKey::new(r.get(0)?, Some(r.get(1)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Claim one held original in captured order, before native submission.
    /// Restart never reclaims an update that already crossed this transition.
    pub(crate) fn claim_creation_update(
        &self,
        key: SessionKey,
    ) -> Result<Option<crate::telegram::Update>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        loop {
            let row: Option<(i64, String, Option<String>, bool)> = tx
                .query_row(
                    "SELECT i.update_id,i.payload_json,i.media_group_id,
                    COALESCE(e.value=COALESCE(current.value,'initial') AND u.allowed=1
                        AND u.tg_user_id=s.creator_user_id AND c.human_id=s.creator_user_id
                        AND s.id=c.topic_session_id,0)
             FROM incoming_updates i
             JOIN interaction_creations c ON c.id=i.topic_creation_id
             LEFT JOIN sessions s ON s.chat_id=?1 AND s.thread_id=?2
             LEFT JOIN users u ON u.tg_user_id=json_extract(i.payload_json,'$.message.from.id')
             LEFT JOIN bot_state e ON e.key='stop_input_epoch:'||i.update_id
             LEFT JOIN bot_state current ON current.key='stop_admission_epoch:'||s.creator_user_id
             WHERE i.status='retained_creation' AND i.turn_id IS NULL
               AND json_extract(i.payload_json,'$.message.chat.id')=?1
               AND json_extract(i.payload_json,'$.message.message_thread_id')=?2
               AND c.phase='ready' AND c.topic_release_ready=1 AND c.topic=?2
               AND COALESCE(json_extract(c.doc,'$.target_chat'),c.entry_chat)=?1
             ORDER BY i.update_id LIMIT 1",
                    params![key.chat_id, key.thread_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let Some((update_id, payload, group, eligible)) = row else {
                tx.commit()?;
                return Ok(None);
            };
            if super::stopping::fenced_on(&tx, key)? || super::maintenance_writer_held_on(&tx, key)?
            {
                return Ok(None);
            }
            tx.execute("UPDATE incoming_updates SET status=?1,updated_at=?2,instance_id=?3 WHERE update_id=?4",
            params![if eligible {"processing"} else {"retired_creation"}, now_string(), self.instance_id, update_id])?;
            if eligible {
                let update = crate::telegram::Update::from_journal(&payload, group)?;
                tx.commit()?;
                return Ok(Some(update));
            }
        }
    }

    /// The last topic of the chat that this store or its configuration knows.
    pub(crate) fn last_topic(&self, chat: i64, reserved: &[i64]) -> Result<i64> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        last_topic_on(&conn, chat, reserved)
    }

    pub(crate) fn empty_topic_profile(
        &self,
        key: SessionKey,
        human: i64,
    ) -> Result<Option<EmptyTopicProfile>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        empty_topic_profile_on(&conn, key, human)
    }
}

#[cfg(test)]
fn creation_on(conn: &Connection, id: &str, human: i64) -> Result<Value> {
    let (doc, phase, topic): (String, String, Option<i64>) = conn.query_row(
        "SELECT doc,phase,topic FROM interaction_creations WHERE id=?1 AND human_id=?2",
        params![id, human],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let intent: Value = serde_json::from_str(&doc)?;
    let reference: InputReference = serde_json::from_value(intent["input_update"].clone())?;
    let mut q=conn.prepare("SELECT i.id,i.phase FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id JOIN sessions destination ON destination.id=i.session_id WHERE s.human_id=?1 AND ((s.update_id=?2 AND ?2 IS NOT NULL) OR (s.channel='conversation' AND s.event_id=?5 AND ?2 IS NULL)) AND destination.chat_id=?3 AND destination.thread_id=?4 ORDER BY i.sequence LIMIT 1")?;
    let rows = q.query_map(
        params![
            human,
            reference.update(),
            intent["entry"]["chat_id"].as_i64(),
            topic,
            reference.event()
        ],
        |r| Ok(json!({"id":r.get::<_,String>(0)?,"phase":r.get::<_,String>(1)?})),
    )?;
    let instructions = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let receipt: Option<Value> = conn.query_row("SELECT event_update,payload_sha256 FROM interaction_creation_receipts WHERE creation_id=?1",[id],|r|Ok(json!({"event_update":r.get::<_,i64>(0)?,"payload_sha256":r.get::<_,String>(1)?,"correlation":"owner_selected_unique_retained_own_bot_service_event","rpc_response_observed":false}))).optional()?;
    Ok(
        json!({"id":id,"intent":intent,"phase":phase,"topic":topic,"instructions":instructions,"receipt_evidence":receipt,"uncertainty":"A recorded intent or topic is not proof of worker incorporation; never replay an unconfirmed topic creation. Inspect retained instruction IDs for downstream delivery recovery."}),
    )
}
/// Additional scoped work reuses a confirmed creation's accepted primary only.
/// No topic, enrollment, instruction or original is changed here.
#[cfg(test)]
pub(super) fn workflow_continuation_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    native: &str,
    reference: &InputReference,
    primary: &str,
) -> Result<()> {
    let id: String = conn.query_row(
        "SELECT id FROM interaction_creations WHERE human_id=?1 AND entry_chat=?2 AND entry_topic=?3 AND input_update=?4",
        params![human,entry.chat_id,entry.thread_id,reference],|r|r.get(0),
    )?;
    let operation = creation_on(conn, &id, human)?;
    anyhow::ensure!(
        operation["phase"] == "ready"
            && operation["intent"]["entry_native"].as_str() == Some(native),
        "Creation continuation needs its confirmed current entry"
    );
    // A continuation owns this original already. Reapplying the initial
    // workflow-exclusion guard would reject every second distinct subtask.
    // Keep competing Matrix/goal selections and original authority fenced.
    let (original, _) =
        super::dialogue::original_owned_on(conn, entry, human, native, reference, "", true)?;
    super::matrix::non_workflow_unclaimed_on(
        conn,
        human,
        &original.channel,
        &original.event_id,
        original.update_id,
    )?;
    eligible_original(conn, &operation, original)?;
    let accepted = operation["instructions"].as_array().is_some_and(|rows| {
        rows.iter()
            .any(|row| row["id"] == primary && row["phase"] == "accepted")
    });
    let enrolled:bool=conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_enrollments e JOIN interaction_instructions i ON i.session_id=e.session_id WHERE e.creation_id=?1 AND e.human_id=?2 AND e.entry_chat=?3 AND e.entry_topic=?4 AND e.target_topic=?5 AND i.id=?6)",
        params![id,human,entry.chat_id,entry.thread_id,operation["topic"].as_i64(),primary],|r|r.get(0),
    )?;
    anyhow::ensure!(
        accepted && enrolled,
        "Creation continuation needs its exact accepted enrolled primary"
    );
    Ok(())
}

#[cfg(test)]
fn eligible_original(conn: &Connection, operation: &Value, original: SourceInput) -> Result<()> {
    let d = &operation["intent"];
    if let Some(prior) = d.get("prior_dispatch") {
        let raw: String = conn.query_row(
            "SELECT doc FROM interaction_sources WHERE id=?1 AND human_id=?2",
            params![
                prior["source_id"]
                    .as_str()
                    .context("Missing prior dispatch")?,
                d["human"].as_i64().context("Missing human")?
            ],
            |r| r.get(0),
        )?;
        if prior["source_sha256"] != format!("{:x}", Sha256::digest(raw.as_bytes())) {
            bail!("Prior dispatch changed before creation effect");
        }
    }
    let origin: ReturnRoute = serde_json::from_value(d["origin"].clone())?;
    if Some(original.text.as_str()) != d["original_text"].as_str()
        || serde_json::to_value(original.transcription)?
            != d.get("transcription").cloned().unwrap_or(Value::Null)
        || serde_json::to_value(original.tribu_source)?
            != d.get("tribu_source").cloned().unwrap_or(Value::Null)
        || original.origin != origin
    {
        bail!("Retained creation original changed");
    }
    Ok(())
}

/// The interaction profile with this store's dynamic targets (creations,
/// new-topic harness): the per-session route resolution, on a connection.
pub(crate) fn interaction_profile_on(
    conn: &Connection,
    base: &InteractionConfig,
) -> Result<InteractionConfig> {
    let mut cfg = base.clone();
    let mut q=conn.prepare("SELECT e.target_topic,e.name,json_extract(c.doc,'$.context.empty_profile.harness') FROM interaction_enrollments e JOIN interaction_creations c ON c.id=e.creation_id JOIN sessions s ON s.id=e.session_id JOIN users u ON u.tg_user_id=s.creator_user_id WHERE e.human_id=?1 AND e.entry_chat=?2 AND e.entry_topic=?3 AND s.creator_user_id=?1 AND u.allowed=1 AND s.chat_id=e.entry_chat AND s.thread_id=e.target_topic ORDER BY e.target_topic")?;
    let rows = q.query_map(params![base.human_id, base.chat_id, base.topic_id], |r| {
        Ok(Target {
            topic_id: r.get(0)?,
            name: r.get(1)?,
            harness: r
                .get::<_, Option<String>>(2)?
                .map(|value| serde_json::from_value(json!(value)))
                .transpose()
                .map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        2,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?,
        })
    })?;
    for target in rows {
        let target = target?;
        if let Some(current) = cfg
            .targets
            .iter_mut()
            .find(|t| t.topic_id == target.topic_id)
        {
            // The worker chosen at creation is a default. A harness the owner
            // later selected explicitly in the profile is the current choice.
            if current.harness.is_none() {
                current.harness = target.harness;
            }
        } else {
            cfg.targets.push(target);
        }
    }
    // Topics first seen after the owner selected a new-topic harness are
    // owned targets on that harness. A creation's explicit worker, or a
    // harness the owner configured, stays the current choice.
    for (topic_id, title, harness) in super::new_topic_harness::owned_on(conn, base)? {
        if let Some(current) = cfg.targets.iter_mut().find(|t| t.topic_id == topic_id) {
            if current.harness.is_none() {
                current.harness = Some(harness);
            }
        } else {
            cfg.targets.push(Target {
                topic_id,
                name: topic_selector(topic_id, title),
                harness: Some(harness),
            });
        }
    }
    // Born on the new core (#1778): the paired human's too, with no native
    // thread in this store that discovery could find.
    let mut born = conn.prepare("SELECT s.thread_id,s.session_title FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id JOIN bot_state b ON b.key='engine_flag_born:'||s.chat_id||':'||s.thread_id WHERE s.creator_user_id=?1 AND u.allowed=1 AND s.chat_id=?2 AND s.thread_id>0 AND s.thread_id!=?3 ORDER BY s.thread_id")?;
    let rows = born.query_map(params![base.human_id, base.chat_id, base.topic_id], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
    })?;
    for row in rows {
        let (topic_id, title) = row?;
        if !cfg.targets.iter().any(|t| t.topic_id == topic_id) {
            cfg.targets.push(Target {
                topic_id,
                name: topic_selector(topic_id, title),
                harness: None,
            });
        }
    }
    if base.discover_owned_sessions {
        // Discovery is local metadata only: never enumerate unrelated native
        // history, start workers, or grant a client access to new targets.
        let mut q = conn.prepare("SELECT s.thread_id,s.session_title FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id WHERE s.creator_user_id=?1 AND u.allowed=1 AND s.chat_id=?2 AND s.thread_id>0 AND s.thread_id!=?3 AND s.codex_thread_id IS NOT NULL AND s.codex_thread_id!='' AND s.force_fresh_thread=0 ORDER BY s.thread_id")?;
        let rows = q.query_map(params![base.human_id, base.chat_id, base.topic_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
        })?;
        for row in rows {
            let (topic_id, title) = row?;
            if cfg.targets.iter().any(|t| t.topic_id == topic_id) {
                continue;
            }
            let name = topic_selector(topic_id, title);
            cfg.targets.push(Target {
                topic_id,
                name,
                harness: None,
            });
        }
    }
    // A saved owner title that can select its topic supersedes a configured
    // selector or a creation label without changing the target ID, worker,
    // or native binding. Any other title, such as one with several words,
    // stays presentation only and the existing selector keeps resolving.
    let mut explicit_titles = conn.prepare_cached(
        "SELECT s.thread_id, b.value FROM sessions s
         JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
         JOIN bot_state b ON b.key='session_title_owner:'||s.chat_id||':'||s.thread_id
         WHERE s.chat_id=?1 AND s.creator_user_id=?2",
    )?;
    let renamed = explicit_titles.query_map(params![base.chat_id, base.human_id], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in renamed {
        let (topic_id, title) = row?;
        if !selectable_title(&title) {
            continue;
        }
        if let Some(target) = cfg
            .targets
            .iter_mut()
            .find(|target| target.topic_id == topic_id)
        {
            target.name = title;
        }
    }
    cfg.validate()?;
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_owner_harness_supersedes_the_worker_chosen_at_creation() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        for topic in [1, 2, 3] {
            store
                .ensure_session(SessionKey::new(100, Some(topic)), 100, &defaults)
                .unwrap();
        }
        {
            let conn = store.conn.lock().unwrap();
            for (update, topic) in [(1, 2), (2, 3)] {
                let id = format!("creation-{topic}");
                conn.execute(
                    "INSERT INTO interaction_creations(id,human_id,entry_chat,entry_topic,input_update,phase,doc,topic,instance_id)
                     VALUES(?1,100,100,1,?2,'committed',?3,?4,'test')",
                    params![id, update, json!({"context":{"empty_profile":{"harness":"codex"}}}).to_string(), topic],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO interaction_enrollments(human_id,entry_chat,entry_topic,target_topic,session_id,name,creation_id)
                     VALUES(100,100,1,?1,(SELECT id FROM sessions WHERE chat_id=100 AND thread_id=?1),?2,?3)",
                    params![topic, format!("t{topic}"), id],
                )
                .unwrap();
            }
        }
        let mut cfg = InteractionConfig {
            human_id: 100,
            chat_id: 100,
            topic_id: 1,
            telegram_projection: false,
            telegram_entry_projection: false,
            native_workflow_returns: false,
            native_routed_returns: false,
            supervision: Default::default(),
            artifact_store: None,
            private_projection: None,
            alerts_repair: None,
            arbiter_topics: vec![],
            general_harness: None,
            new_topic_harness: None,
            idle_status_card_seconds: None,
            discover_owned_sessions: false,
            topic_workspace_root: None,
            expression_pack: None,
            matrix_targets: None,
            matrix_transport: None,
            claude_foreground: None,
            claude_quota_resume_topics: Default::default(),
            muse_quota_resume_topics: Default::default(),
            antigravity_quota_resume_topics: Default::default(),
            original_delivery: Default::default(),
            goose_foreground: None,
            muse_foreground: None,
            qwen_foreground: None,
            minimax_foreground: None,
            antigravity_foreground: None,
            antigravity_matrix_foreground: None,
            matrix_inbox_channel: None,
            matrix_mailbox_observation: None,
            matrix_publication: None,
            matrix_publication_socket: None,
            targets: vec![Target {
                name: "Selected".into(),
                topic_id: 2,
                harness: Some(crate::execution::Harness::Claude),
            }],
        };
        let mut worker: crate::interaction::ForegroundConfig = serde_json::from_value(json!({
            "transport":{"command":["/bin/true"],
                "source":{"kind":"body","being_ref":format!("dm:being:v1:{}", "A".repeat(43)),
                    "embodiment_id":"fixture-receiver"},"timeout_seconds":5},
            "worker_command":["/bin/true"]
        }))
        .unwrap();
        worker.interaction_direct = true;
        cfg.claude_foreground = Some(worker);
        let merged = store.interaction_profile(&cfg).unwrap();
        let harness = |topic| {
            merged
                .targets
                .iter()
                .find(|t| t.topic_id == topic)
                .unwrap()
                .harness
        };
        assert_eq!(harness(2), Some(crate::execution::Harness::Claude));
        assert_eq!(harness(3), Some(crate::execution::Harness::Codex));
    }

    #[test]
    fn discovery_is_opt_in_owned_bound_current_and_preserves_explicit_names() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults).unwrap();
        for (chat, topic, owner, title) in [
            (100, 1, 100, "Entry"),
            (100, 2, 100, "Duplicate"),
            (100, 3, 100, "Duplicate"),
            (100, 4, 101, "OtherHuman"),
            (101, 5, 100, "OtherChat"),
            (100, 6, 100, "Unbound"),
            (100, 7, 100, "t999"),
            (100, 8, 100, "Two Words"),
            (100, 9, 100, "Retired"),
            (100, 10, 100, "OriginalTitle"),
        ] {
            let key = SessionKey::new(chat, Some(topic));
            store.ensure_session(key, owner, &defaults).unwrap();
            store.set_session_title(key, Some(title)).unwrap();
            if topic != 6 {
                store
                    .set_session_codex_thread(key, &format!("native-{topic}"))
                    .unwrap();
            }
        }
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET force_fresh_thread=1 WHERE thread_id=9",
                [],
            )
            .unwrap();
        let mut cfg = InteractionConfig {
            human_id: 100,
            chat_id: 100,
            topic_id: 1,
            telegram_projection: false,
            telegram_entry_projection: false,
            native_workflow_returns: false,
            native_routed_returns: false,
            supervision: Default::default(),
            artifact_store: None,
            private_projection: None,
            alerts_repair: None,
            arbiter_topics: vec![],
            general_harness: None,
            new_topic_harness: None,
            idle_status_card_seconds: None,
            discover_owned_sessions: false,
            topic_workspace_root: None,
            expression_pack: None,
            matrix_targets: None,
            matrix_transport: None,
            claude_foreground: None,
            claude_quota_resume_topics: Default::default(),
            muse_quota_resume_topics: Default::default(),
            antigravity_quota_resume_topics: Default::default(),
            original_delivery: Default::default(),
            goose_foreground: None,
            muse_foreground: None,
            qwen_foreground: None,
            minimax_foreground: None,
            antigravity_foreground: None,
            antigravity_matrix_foreground: None,
            matrix_inbox_channel: None,
            matrix_mailbox_observation: None,
            matrix_publication: None,
            matrix_publication_socket: None,
            targets: vec![Target {
                name: "Explicit".into(),
                topic_id: 10,
                harness: None,
            }],
        };
        assert_eq!(store.interaction_profile(&cfg).unwrap().targets.len(), 1);
        cfg.discover_owned_sessions = true;
        let discovered = store.interaction_profile(&cfg).unwrap();
        assert_eq!(
            discovered
                .targets
                .iter()
                .map(|t| t.topic_id)
                .collect::<Vec<_>>(),
            vec![10, 2, 3, 7, 8]
        );
        assert_eq!(discovered.resolve("Duplicate").len(), 2);
        assert_eq!(
            discovered.resolve("t3"),
            vec![SessionKey::new(100, Some(3))]
        );
        assert_eq!(discovered.targets[0].name, "Explicit");
        assert_eq!(discovered.targets[3].name, "t7");
        assert_eq!(discovered.targets[4].name, "t8");
        let labels = store.interaction_target_labels(&discovered).unwrap();
        assert_eq!(
            labels[4],
            json!({"name":"t8","display_name":"Two Words","stable_selector":"t8","visible_handoff":true})
        );
        store
            .observe_topic(
                SessionKey::new(100, Some(8)),
                Some("Actual Topic Name"),
                None,
                None,
                json!({"kind":"telegram_update","update_id":4}),
            )
            .unwrap();
        let labels = store.interaction_target_labels(&discovered).unwrap();
        assert_eq!(labels[4]["display_name"], "Actual Topic Name");
        assert_eq!(labels[4]["stable_selector"], "t8");
        assert!(discovered.resolve("t999").is_empty());
        // An archived session leaves the labels and still resolves for human input.
        let scope = crate::store::ArchiveScope {
            human: 100,
            chats: vec![100],
            protected: vec![],
        };
        store
            .session_archive_apply(
                &scope,
                crate::store::ArchiveAction::Archive,
                "labels",
                Some("done"),
                100,
                &[8],
            )
            .unwrap();
        let hidden = store.interaction_target_labels(&discovered).unwrap();
        assert_eq!(hidden.len(), labels.len() - 1);
        assert!(hidden.iter().all(|label| label["stable_selector"] != "t8"));
        assert_eq!(
            discovered.resolve("t8"),
            vec![SessionKey::new(100, Some(8))]
        );
        store
            .session_archive_apply(
                &scope,
                crate::store::ArchiveAction::Restore,
                "labels-restore",
                None,
                100,
                &[8],
            )
            .unwrap();
        assert_eq!(
            store.interaction_target_labels(&discovered).unwrap(),
            labels
        );

        let configured = SessionKey::new(100, Some(10));
        store
            .set_explicit_session_title(configured, "Refactor")
            .unwrap();
        let renamed = store.interaction_profile(&cfg).unwrap();
        assert_eq!(renamed.resolve("Refactor"), vec![configured]);
        assert_eq!(renamed.resolve("t10"), vec![configured]);
        assert!(renamed.resolve("Explicit").is_empty());
        assert_eq!(
            store
                .get_session(configured)
                .unwrap()
                .unwrap()
                .codex_thread_id
                .as_deref(),
            Some("native-10")
        );

        // An explicit rename does not let a topic select another topic's ID
        // or turn the owner-only entry alias into a work destination. Such a
        // title, like one with several words, keeps the configured selector.
        for title in ["Two Words", "t3", "general"] {
            store.set_explicit_session_title(configured, title).unwrap();
            let renamed = store.interaction_profile(&cfg).unwrap();
            assert_eq!(renamed.targets[0].name, "Explicit");
            assert_eq!(renamed.resolve("Explicit"), vec![configured]);
            assert_eq!(renamed.resolve("t10"), vec![configured]);
            assert!(renamed.resolve("Refactor").is_empty());
        }
        assert_eq!(
            store.interaction_profile(&cfg).unwrap().resolve("t3"),
            vec![SessionKey::new(100, Some(3))]
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET creator_user_id=101 WHERE thread_id=2",
                [],
            )
            .unwrap();
        assert!(
            store
                .interaction_profile(&cfg)
                .unwrap()
                .resolve("t2")
                .is_empty()
        );
        // No number of owned conversations takes down the whole entry.
        for topic in 100..400 {
            let key = SessionKey::new(100, Some(topic));
            store.ensure_session(key, 100, &defaults).unwrap();
            store
                .set_session_codex_thread(key, &format!("native-{topic}"))
                .unwrap();
        }
        let many = store.interaction_profile(&cfg).unwrap();
        assert_eq!(many.targets.len(), 304);
        assert_eq!(many.resolve("t399"), vec![SessionKey::new(100, Some(399))]);
        store
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE users SET allowed=0 WHERE tg_user_id=100", [])
            .unwrap();
        assert_eq!(store.interaction_profile(&cfg).unwrap().targets.len(), 1);
    }
}
