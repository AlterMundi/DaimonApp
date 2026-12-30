//! Retained creation intents and enrollment in the existing interaction registry.
use super::*;
use crate::interaction::{
    EmptyTopicProfile, InputReference, InteractionConfig, RequestRelation, ReturnRoute,
    SourceInput, Target,
};
use anyhow::bail;
use serde_json::{Value, json};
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
    pub const CREATION_CONTEXT_MAX_BYTES: usize = 48_000;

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

    pub fn interaction_creation(&self, id: &str, human: i64) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        creation_on(&conn, id, human)
    }

    pub(crate) fn direct_topic_by_update(
        &self,
        human: i64,
        chat: i64,
        update: i64,
    ) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let id: String = conn.query_row(
            "SELECT id FROM interaction_creations WHERE human_id=?1 AND input_update=?2
               AND json_extract(doc,'$.kind')='telegram_topic' AND json_extract(doc,'$.target_chat')=?3",
            params![human, update, chat], |r| r.get(0),
        )?;
        creation_on(&conn, &id, human)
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

    pub(crate) fn prepare_direct_topic(
        &self,
        entry: SessionKey,
        human: i64,
        update: i64,
        title: (&str, bool),
        target_chat: i64,
        root: Option<&Path>,
    ) -> Result<Option<(Value, bool)>> {
        let (name, automatic_title) = title;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let id = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("telegram-topic:{update}").as_bytes(),
        )
        .to_string();
        if let Some(existing) = tx.query_row(
            "SELECT id FROM interaction_creations WHERE human_id=?1
               AND ((entry_chat=?2 AND entry_topic=?3 AND input_update=?4)
                 OR (phase!='ready' AND COALESCE(json_extract(doc,'$.target_chat'),entry_chat)=?5
                   AND (lower(json_extract(doc,'$.name'))=lower(?6)
                     OR (?7 AND entry_chat=?2 AND entry_topic=?3 AND json_extract(doc,'$.automatic_title')=1))))
             ORDER BY input_update=?4 DESC LIMIT 1",
            params![human, entry.chat_id, entry.thread_id, update, target_chat, name, automatic_title],
            |r| r.get::<_, String>(0),
        ).optional()? {
            return Ok(Some((creation_on(&tx, &existing, human)?, false)));
        }
        let Some(root) = root else {
            return Ok(None);
        };
        let intent = json!({"kind":"telegram_topic","id":id,"human":human,"entry":entry,
            "input_update":update,"name":name,"target_chat":target_chat,"automatic_title":automatic_title,
            "context":{"topic_workspace_root":root}});
        eligible_direct_topic(&tx, &intent)?;
        tx.execute(
            "INSERT INTO interaction_creations(id,human_id,entry_chat,entry_topic,input_update,phase,doc,instance_id)
             VALUES(?1,?2,?3,?4,?5,'prepared',?6,?7)",
            params![id, human, entry.chat_id, entry.thread_id, update, intent.to_string(), self.instance_id],
        )?;
        let operation = creation_on(&tx, &id, human)?;
        tx.commit()?;
        Ok(Some((operation, true)))
    }

    pub(super) fn finish_direct_topic_on(
        &self,
        conn: &Connection,
        id: &str,
        key: SessionKey,
        human: i64,
    ) -> Result<()> {
        let op = creation_on(conn, id, human)?;
        let intent = &op["intent"];
        anyhow::ensure!(
            intent["kind"] == "telegram_topic" && op["phase"] == "topic_known",
            "Direct topic has no confirmed receipt"
        );
        eligible_direct_topic(conn, intent)?;
        anyhow::ensure!(
            intent["target_chat"] == key.chat_id
                && op["topic"] == key.thread_id
                && !super::stopping::fenced_on(conn, key)?
                && !super::maintenance_writer_held_on(conn, key)?,
            "Confirmed topic destination changed"
        );
        anyhow::ensure!(conn.execute(
            "UPDATE interaction_creations SET phase='ready',topic_session_id=(SELECT id FROM sessions
               WHERE chat_id=?4 AND thread_id=?5 AND creator_user_id=?2)
             WHERE id=?1 AND human_id=?2 AND instance_id=?3",
            params![id, human, self.instance_id, key.chat_id, key.thread_id],
        )? == 1, "Confirmed topic claim changed");
        Ok(())
    }

    #[cfg(test)]
    pub fn interaction_creation_for_input(
        &self,
        key: SessionKey,
        human: i64,
        update: impl Into<InputReference>,
    ) -> Result<Value> {
        self.interaction_find_creation_for_input(key, human, update)?
            .context("No retained creation for this original input")
    }

    /// Absence is distinct from an unreadable or corrupt retained intent.
    pub fn interaction_find_creation_for_input(
        &self,
        key: SessionKey,
        human: i64,
        update: impl Into<InputReference>,
    ) -> Result<Option<Value>> {
        let update = update.into();
        update.validate()?;
        let conn = self.conn.lock().expect("store mutex poisoned");
        let id:Option<String>=conn.query_row("SELECT id FROM interaction_creations WHERE human_id=?1 AND entry_chat=?2 AND entry_topic=?3 AND input_update=?4",params![human,key.chat_id,key.thread_id,update],|r|r.get(0)).optional()?;
        id.map(|id| creation_on(&conn, &id, human)).transpose()
    }

    pub(crate) fn owner_empty_topic_entry_native(
        &self,
        entry: SessionKey,
        human: i64,
    ) -> Result<String> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        bound_creation_entry_on(&conn, entry, human)
    }

    pub(crate) fn owner_empty_topic_direct_original(
        &self,
        entry: SessionKey,
        origin: SessionKey,
        human: i64,
        reference: &InputReference,
        channel: &str,
    ) -> Result<(SourceInput, Option<crate::telegram::Message>)> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        direct_creation_original_on(&conn, entry, origin, human, reference, channel)
    }

    pub(crate) fn owner_empty_topic_relay_native(
        &self,
        entry: SessionKey,
        human: i64,
        reference: &InputReference,
    ) -> Result<String> {
        reference.validate()?;
        let conn = self.conn.lock().expect("store mutex poisoned");
        super::session_requests::relayed_telegram_original_on(
            &conn, human, entry, None, reference,
        )?
        .context("Empty topic requires an accepted first-hop human original")?;
        bound_creation_entry_on(&conn, entry, human)
    }

    pub(crate) fn interaction_creation_original(
        &self,
        entry: SessionKey,
        human: i64,
        native: &str,
        reference: &InputReference,
        channel: &str,
        allow_relay: bool,
    ) -> Result<(SourceInput, Option<crate::telegram::Message>)> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (source, message, _) = creation_original_on(
            &conn,
            entry,
            human,
            native,
            reference,
            channel,
            allow_relay,
            false,
        )?;
        Ok((source, message))
    }

    /// Freeze one original, attributed context package before a topic RPC.
    #[allow(clippy::too_many_arguments)]
    pub fn interaction_prepare_creation(
        &self,
        key: SessionKey,
        human: i64,
        native: &str,
        update: impl Into<InputReference>,
        name: &str,
        reason: &str,
        context: &Value,
        closed: &tokio_util::sync::CancellationToken,
    ) -> Result<(Value, bool)> {
        let update = update.into();
        update.validate()?;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (source, _, relay) = selected_creation_original_on(
            &tx,
            key,
            human,
            native,
            &update,
            context,
            context["purpose"] != "interview",
            false,
        )?;
        let text = source.text;
        let transcription = source.transcription;
        let tribu_source = source.tribu_source;
        if text.trim().is_empty()
            || text.trim_start().starts_with('/')
            || context.to_string().len() > Self::CREATION_CONTEXT_MAX_BYTES
        {
            return Err(anyhow!("Unsupported original input or context"));
        }
        let id = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!(
                "interaction-create:{human}:{}:{}:{update}",
                key.chat_id, key.thread_id
            )
            .as_bytes(),
        )
        .to_string();
        let mut doc = json!({"id":id,"human":human,"entry":key,"entry_native":native,"input_update":update,"name":name,"reason":reason,"context":context,"original_text":text,"origin":source.origin});
        if let Some(relay) = relay {
            doc["original_relay"] = relay;
            doc["original_channel"] = json!(source.channel);
        }
        if let Some(source) = tribu_source {
            doc["tribu_source"] = serde_json::to_value(source)?;
        }
        if let Some(transcription) = &transcription {
            doc["transcription"] = serde_json::to_value(transcription)?;
        }
        if let Some(existing) = tx
            .query_row(
                "SELECT doc FROM interaction_creations WHERE id=?1",
                [&id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            let frozen: Value = serde_json::from_str(&existing)?;
            // An exact retry reuses the pre-RPC scope. A normal creation may
            // itself have since enrolled this source; do not reinterpret that
            // as a new prior dispatch or replace an existing split's scope.
            if let Some(prior) = frozen.get("prior_dispatch") {
                doc["prior_dispatch"] = prior.clone();
                if let Some(object) = doc["context"].as_object_mut() {
                    object
                        .entry("creation_scope")
                        .or_insert_with(|| frozen["context"]["creation_scope"].clone());
                }
            }
            if let Some(context) = doc["context"].as_object_mut() {
                for field in ["independent_workspace", "topic_workspace_root"] {
                    match frozen["context"].get(field) {
                        Some(value) => context.insert(field.into(), value.clone()),
                        None => context.remove(field),
                    };
                }
            }
            if frozen != doc {
                return Err(anyhow!("Creation intent is immutable"));
            }
            return Ok((creation_on(&tx, &id, human)?, false));
        }
        let reserved_elsewhere: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_creations WHERE human_id=?1 AND input_update=?2)",
            params![human, update],
            |r| r.get(0),
        )?;
        anyhow::ensure!(
            !reserved_elsewhere,
            "Original input already has a retained creation"
        );
        // A mixed original may already have an immutable dispatch. Creation
        // adds exactly its confirmed topic; it never rewrites that source plan.
        let prior: Option<(String, String)> = tx.query_row(
            "SELECT id,doc FROM interaction_sources WHERE human_id=?1
             AND json_array_length(doc,'$.target_sessions')>0
             AND ((update_id=?2 AND ?2 IS NOT NULL) OR (channel='conversation' AND event_id=?3 AND ?2 IS NULL))",
            params![human, update.update(), update.event()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional()?;
        if let Some((source_id, raw)) = prior {
            let prior: SourceInput = serde_json::from_str(&raw)?;
            if prior.human_id != human
                || prior.text != doc["original_text"]
                || serde_json::to_value(&prior.origin)? != doc["origin"]
                || prior.transcription != transcription
                || prior.target_sessions.len() >= 64
            {
                bail!("Creation must preserve the exact routed original and target bound");
            }
            doc["prior_dispatch"] = json!({"source_id":source_id,
                "source_sha256":format!("{:x}",Sha256::digest(raw.as_bytes())),
                "meaning":"Existing dispatch and accepted work remain unchanged; this creation adds only its distinct new topic."});
            let scope = json!({"kind":"additional_creation_from_same_original",
                "name":name,"reason":reason,"prior_dispatch":doc["prior_dispatch"],
                "authority":"Owner-selected scope for the remaining distinct clause, not new human speech. Existing dispatched work remains with its receivers and must not be replayed."});
            doc["context"]
                .as_object_mut()
                .context("Scoped creation needs an object context")?
                .insert("creation_scope".into(), scope);
            if doc["context"].to_string().len() > Self::CREATION_CONTEXT_MAX_BYTES {
                bail!("Scoped creation context exceeds its existing bound");
            }
        }
        let duplicate: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_creations WHERE human_id=?1
               AND lower(json_extract(doc,'$.name'))=lower(?4)
               AND ((entry_chat=?2 AND entry_topic=?3) OR
                    (phase!='ready' AND json_extract(doc,'$.target_chat')=?2)))",
            params![human, key.chat_id, key.thread_id, name],
            |r| r.get(0),
        )?;
        if duplicate {
            return Err(anyhow!(
                "A retained creation already reserves this title; inspect it instead of duplicating it"
            ));
        }
        tx.execute("INSERT INTO interaction_creations(id,human_id,entry_chat,entry_topic,input_update,phase,doc,instance_id) VALUES(?1,?2,?3,?4,?5,'prepared',?6,?7)",params![id,human,key.chat_id,key.thread_id,update,doc.to_string(),self.instance_id])?;
        if closed.is_cancelled() {
            return Err(anyhow!("Native request closed before creation commitment"));
        }
        tx.commit()?;
        drop(conn);
        Ok((self.interaction_creation(&id, human)?, true))
    }

    /// Claim only a known-unsent mutation or a confirmed topic for explicit
    /// recovery. Concurrent calls, completed plans and unknown effects only inspect.
    pub fn interaction_creation_resume(
        &self,
        key: SessionKey,
        human: i64,
        update: impl Into<InputReference>,
        closed: &tokio_util::sync::CancellationToken,
    ) -> Result<(Value, bool)> {
        self.claim_creation_resume(key, human, update.into(), closed, false)
    }

    pub(crate) fn claim_creation_resume(
        &self,
        key: SessionKey,
        human: i64,
        update: InputReference,
        closed: &tokio_util::sync::CancellationToken,
        direct_command: bool,
    ) -> Result<(Value, bool)> {
        update.validate()?;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let id:String=tx.query_row("SELECT id FROM interaction_creations WHERE human_id=?1 AND entry_chat=?2 AND entry_topic=?3 AND input_update=?4",params![human,key.chat_id,key.thread_id,update],|r|r.get(0))?;
        let operation = creation_on(&tx, &id, human)?;
        anyhow::ensure!(
            (operation["intent"]["kind"] == "telegram_topic") == direct_command,
            "Use the creation controls for this original"
        );
        let phase = match operation["phase"].as_str() {
            Some("retained_unsent") => "prepared",
            Some("retained_topic") => "topic_known",
            _ => return Ok((operation, false)),
        };
        eligible(&tx, &operation)?;
        tx.execute(
            "UPDATE interaction_creations SET phase=?1,instance_id=?2 WHERE id=?3",
            params![phase, self.instance_id, id],
        )?;
        if closed.is_cancelled() {
            return Err(anyhow!("Native request closed before recovery commitment"));
        }
        let operation = creation_on(&tx, &id, human)?;
        tx.commit()?;
        Ok((operation, true))
    }

    /// Associate an operator-selected retained own-bot service event, never
    /// manufacture an RPC receipt or retry an uncertain createForumTopic call.
    pub fn interaction_creation_reconcile(
        &self,
        id: &str,
        human: i64,
        bot: i64,
        event: i64,
        reserved: &[i64],
    ) -> Result<(Value, bool)> {
        anyhow::ensure!(
            bot > 0 && reserved.len() <= 128 && reserved.iter().all(|v| *v > 0),
            "Invalid receipt selection"
        );
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let op = creation_on(&tx, id, human)?;
        let selected: Option<(i64, i64)> = tx.query_row("SELECT event_update,bot_id FROM interaction_creation_receipts WHERE creation_id=?1", [id], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
        if let Some(prior) = selected {
            anyhow::ensure!(
                prior == (event, bot),
                "Retained creation evidence is immutable"
            );
            return Ok((op, false));
        }
        eligible(&tx, &op)?;
        anyhow::ensure!(
            op["phase"] == "uncertain" && op["topic"].is_null(),
            "Creation does not need receipt reconciliation"
        );
        let key: SessionKey = serde_json::from_value(op["intent"]["entry"].clone())?;
        let chat = op["intent"]["target_chat"].as_i64().unwrap_or(key.chat_id);
        let original: InputReference =
            serde_json::from_value(op["intent"]["input_update"].clone())?;
        let original = original
            .update()
            .context("Telegram receipt requires an original Telegram input")?;
        anyhow::ensure!(
            event > original,
            "Service event predates the selected original"
        );
        let name = op["intent"]["name"]
            .as_str()
            .context("Missing retained title")?;
        let raw: String = tx.query_row(
            "SELECT payload_json FROM incoming_updates WHERE update_id=?1",
            [event],
            |r| r.get(0),
        )?;
        anyhow::ensure!(raw.len() <= 16384, "Service evidence exceeds bound");
        let update: crate::telegram::Update = serde_json::from_str(&raw)?;
        let m = update.message.context("Missing service message")?;
        let topic = m.message_thread_id.context("Missing service topic")?;
        anyhow::ensure!(
            update.update_id == event
                && m.chat.id == chat
                && m.message_id > 0
                && topic > 0
                && (chat != key.chat_id || topic != key.thread_id),
            "Service event does not match this entry"
        );
        anyhow::ensure!(
            m.from.as_ref().is_some_and(|u| u.id == bot && u.is_bot),
            "Service author is not the configured bot"
        );
        anyhow::ensure!(
            m.forum_topic_created
                .as_ref()
                .is_some_and(|t| t.name == name && t.is_name_implicit != Some(true)),
            "Service title does not match the retained creation"
        );
        anyhow::ensure!(
            !reserved.contains(&topic),
            "Topic already belongs to the configured registry"
        );
        let matching: i64 = tx.query_row(
            "SELECT count(*) FROM incoming_updates i WHERE i.update_id>?1
               AND json_extract(i.payload_json,'$.message.chat.id')=?2
               AND json_extract(i.payload_json,'$.message.from.id')=?3
               AND json_extract(i.payload_json,'$.message.from.is_bot')=1
               AND json_extract(i.payload_json,'$.message.forum_topic_created.name')=?4
               AND NOT EXISTS(SELECT 1 FROM interaction_creations known
                 WHERE known.topic=json_extract(i.payload_json,'$.message.message_thread_id')
                   AND known.topic!=?5 AND COALESCE(json_extract(known.doc,'$.target_chat'),known.entry_chat)=?2)",
            params![original, chat, bot, name, topic],
            |r| r.get(0),
        )?;
        let intents: i64 = tx.query_row(
            "SELECT count(*) FROM interaction_creations
               WHERE COALESCE(json_extract(doc,'$.target_chat'),entry_chat)=?1
                 AND lower(json_extract(doc,'$.name'))=lower(?2)
                 AND (topic IS NULL OR topic=?3)",
            params![chat, name, topic],
            |r| r.get(0),
        )?;
        anyhow::ensure!(
            matching == 1 && intents == 1,
            "Retained creation correlation is ambiguous"
        );
        let used: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM sessions WHERE chat_id=?1 AND thread_id=?2) OR EXISTS(SELECT 1 FROM interaction_creations WHERE COALESCE(json_extract(doc,'$.target_chat'),entry_chat)=?1 AND topic=?2) OR EXISTS(SELECT 1 FROM interaction_enrollments WHERE entry_chat=?1 AND target_topic=?2)",params![chat,topic],|r|r.get(0))?;
        anyhow::ensure!(!used, "Service topic already has an owner or receipt");
        for target in [key, SessionKey::new(chat, Some(topic))] {
            anyhow::ensure!(
                !super::stopping::fenced_on(&tx, target)?
                    && !super::maintenance_writer_held_on(&tx, target)?,
                "Selected creation is held"
            );
        }
        tx.execute("INSERT INTO interaction_creation_receipts(creation_id,event_update,chat_id,topic_id,bot_id,payload_sha256) VALUES(?1,?2,?3,?4,?5,?6)",params![id,event,chat,topic,bot,format!("{:x}",Sha256::digest(raw.as_bytes()))])?;
        anyhow::ensure!(tx.execute("UPDATE interaction_creations SET phase='retained_topic',topic=?1 WHERE id=?2 AND human_id=?3 AND phase='uncertain' AND topic IS NULL",params![topic,id,human])? == 1, "Creation changed before reconciliation");
        tx.execute("INSERT INTO audit_log(actor_user_id,action,details_json,created_at) VALUES(NULL,'creation_receipt_reconciled',?1,?2)",params![json!({"creation":id,"event_update":event,"actor":"authenticated_owner_local_operator","authority":"retained_original","rpc_response_observed":false}).to_string(),now_string()])?;
        let value = creation_on(&tx, id, human)?;
        tx.commit()?;
        Ok((value, true))
    }

    pub fn interaction_creation_suspend(&self, id: &str, human: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute("UPDATE interaction_creations SET phase=CASE phase WHEN 'prepared' THEN 'retained_unsent' WHEN 'creating_topic' THEN 'uncertain' ELSE 'retained_topic' END WHERE id=?1 AND human_id=?2 AND instance_id=?3 AND phase IN ('prepared','creating_topic','topic_known')",params![id,human,self.instance_id])?;
        Ok(())
    }

    /// Mark the external mutation before sending it. Unknown RPC outcomes never retry.
    pub fn interaction_creation_start(&self, id: &str, human: i64) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let operation = creation_on(&tx, id, human)?;
        eligible(&tx, &operation)?;
        if tx.execute("UPDATE interaction_creations SET phase='creating_topic' WHERE id=?1 AND human_id=?2 AND phase='prepared' AND instance_id=?3",params![id,human,self.instance_id])?!=1 {return Err(anyhow!("Creation cannot be replayed"));}
        tx.commit()?;
        Ok(())
    }

    /// Allocate a destination in this standalone receiver, without a Telegram
    /// effect. Reservation and receipt share one transaction, so a lost return
    /// resumes the same destination rather than allocating another one.
    /// `give`: the number that others who make topics here leave free above the
    /// last one known (`FlagStore::local_topic`); none: there are no others.
    pub fn interaction_creation_local_topic(
        &self,
        id: &str,
        human: i64,
        reserved: &[i64],
        give: impl FnOnce(i64) -> Result<Option<i64>>,
    ) -> Result<i64> {
        if reserved.len() > 128 || reserved.iter().any(|id| *id <= 0) {
            bail!("Invalid configured destination reservations");
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let operation = creation_on(&tx, id, human)?;
        eligible(&tx, &operation)?;
        let current: bool = tx.query_row(
            "SELECT instance_id=?1 FROM interaction_creations WHERE id=?2 AND human_id=?3",
            params![self.instance_id, id, human],
            |r| r.get(0),
        )?;
        if !current {
            bail!("Creation is not claimed by this receiver");
        }
        if operation["phase"] == "topic_known" {
            return operation["topic"]
                .as_i64()
                .context("Local destination receipt missing");
        }
        if operation["phase"] != "prepared" {
            bail!("Local creation is not claimed for execution");
        }
        let chat = operation["intent"]["entry"]["chat_id"]
            .as_i64()
            .context("Missing entry")?;
        let previous = last_topic_on(&tx, chat, reserved)?;
        let next = previous
            .checked_add(1)
            .context("Local destination namespace exhausted")?;
        let topic = give(previous)?.unwrap_or(next);
        // One given before a crash is still this creation's, though others came
        // after it.
        let used: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE chat_id=?1 AND thread_id=?2) OR EXISTS(SELECT 1 FROM interaction_creations WHERE entry_chat=?1 AND topic=?2)",
            params![chat, topic],
            |r| r.get(0),
        )?;
        anyhow::ensure!(
            !used && !reserved.contains(&topic),
            "Local destination already in use"
        );
        if tx.execute("UPDATE interaction_creations SET topic=?1,phase='topic_known' WHERE id=?2 AND human_id=?3 AND phase='prepared' AND instance_id=?4",params![topic,id,human,self.instance_id])? != 1 {
            bail!("Local destination reservation changed");
        }
        tx.commit()?;
        Ok(topic)
    }

    /// The last topic of the chat that this store or its configuration knows.
    pub(crate) fn last_topic(&self, chat: i64, reserved: &[i64]) -> Result<i64> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        last_topic_on(&conn, chat, reserved)
    }

    pub fn interaction_creation_topic(&self, id: &str, human: i64, topic: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        if topic<=0 || conn.execute("UPDATE interaction_creations SET topic=?1,phase='topic_known' WHERE id=?2 AND human_id=?3 AND phase='creating_topic' AND instance_id=?4",params![topic,id,human,self.instance_id])?!=1 {return Err(anyhow!("Creation topic receipt unavailable"));}
        Ok(())
    }

    pub(crate) fn empty_topic_profile(
        &self,
        key: SessionKey,
        human: i64,
    ) -> Result<Option<EmptyTopicProfile>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        empty_topic_profile_on(&conn, key, human)
    }

    /// Commit the selection and open ingress together, without a native admission.
    pub(crate) fn interaction_empty_creation_finish(
        &self,
        id: &str,
        human: i64,
        selected: &EmptyTopicProfile,
    ) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let operation = creation_on(&tx, id, human)?;
        eligible(&tx, &operation)?;
        let d = &operation["intent"];
        anyhow::ensure!(
            operation["phase"] == "topic_known"
                && d["context"]["empty_profile"] == serde_json::to_value(selected)?,
            "Confirmed empty topic selection changed"
        );
        let entry: SessionKey = serde_json::from_value(d["entry"].clone())?;
        let topic = operation["topic"].as_i64().context("Missing topic")?;
        let session: i64 = tx.query_row(
            "SELECT s.id FROM sessions s
            WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3
            AND s.codex_thread_id IS NULL AND s.force_fresh_thread=1
            AND ((NOT ?5 AND s.cwd=?4)
                OR (s.cwd=s.topic_folder AND s.topic_folder_owner=?3
                    AND s.topic_folder_claim IS NOT NULL))
            AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.session_id=s.id)
            AND NOT EXISTS(SELECT 1 FROM interaction_instructions i WHERE i.session_id=s.id)",
            params![
                entry.chat_id,
                topic,
                human,
                d["context"]["empty_workspace"].as_str(),
                // Every created topic starts in its own claimed folder (#1441).
                selected.harness == crate::execution::Harness::Codex
            ],
            |row| row.get(0),
        )?;
        let name = d["name"].as_str().context("Missing retained topic name")?;
        let selector = if name.contains(' ') {
            format!("t{topic}")
        } else {
            name.to_owned()
        };
        tx.execute("INSERT INTO interaction_enrollments(human_id,entry_chat,entry_topic,target_topic,session_id,name,creation_id)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",params![human,entry.chat_id,entry.thread_id,topic,session,selector,id])?;
        anyhow::ensure!(
            tx.execute(
                "UPDATE interaction_creations SET phase='ready',
            topic_session_id=?2,topic_release_ready=1 WHERE id=?1 AND instance_id=?3",
                params![id, session, self.instance_id]
            )? == 1,
            "Empty topic creation owner changed"
        );
        let revision = super::presentation::entry_binding(
            &tx,
            human,
            SessionKey::new(entry.chat_id, Some(topic)),
            session,
        )?;
        tx.commit()?;
        Ok(
            json!({"revision":revision,"conversation_id":session,"native_session":null,
            "harness":selected.harness,"model":selected.model,"effort":selected.effort}),
        )
    }

    /// Enroll the actual owned destination and admit its original input atomically.
    pub fn interaction_creation_finish(
        &self,
        id: &str,
        human: i64,
        channel: &str,
        route: Option<(
            crate::execution::Harness,
            &crate::interaction::MatrixDestination,
        )>,
    ) -> Result<crate::interaction::Instruction> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let operation = creation_on(&tx, id, human)?;
        eligible(&tx, &operation)?;
        if operation["phase"] != "topic_known" {
            return Err(anyhow!("Creation has no confirmed topic"));
        }
        let d = &operation["intent"];
        anyhow::ensure!(
            d["context"]["empty_profile"].is_null(),
            "Empty topic cannot admit its creation original"
        );
        let entry: SessionKey = serde_json::from_value(d["entry"].clone())?;
        let topic = operation["topic"].as_i64().context("Missing topic")?;
        let session:i64=tx.query_row("SELECT id FROM sessions WHERE chat_id=?1 AND thread_id=?2 AND creator_user_id=?3 AND codex_thread_id IS NULL AND force_fresh_thread=1",params![entry.chat_id,topic,human],|r|r.get(0))?;
        let source = SourceInput {
            telegram_files: vec![],
            telegram_album_members: Vec::new(),
            tribu_source: serde_json::from_value(
                d.get("tribu_source").cloned().unwrap_or(Value::Null),
            )?,
            transcription: serde_json::from_value(
                d.get("transcription").cloned().unwrap_or(Value::Null),
            )?,
            channel: if d["input_update"].is_string() {
                "conversation".into()
            } else {
                d["original_channel"].as_str().unwrap_or(channel).into()
            },
            event_id: serde_json::from_value::<InputReference>(d["input_update"].clone())?.event(),
            update_id: d["input_update"].as_i64(),
            human_id: human,
            target_sessions: vec![session],
            origin: serde_json::from_value::<ReturnRoute>(d["origin"].clone())?,
            text: d["original_text"]
                .as_str()
                .context("Missing original text")?
                .into(),
        };
        let source = if let Some(prior) = d.get("prior_dispatch") {
            let raw: String = tx.query_row(
                "SELECT doc FROM interaction_sources WHERE id=?1 AND human_id=?2",
                params![
                    prior["source_id"]
                        .as_str()
                        .context("Missing prior dispatch")?,
                    human
                ],
                |r| r.get(0),
            )?;
            if prior["source_sha256"] != format!("{:x}", Sha256::digest(raw.as_bytes())) {
                bail!("Prior dispatch changed; preserve creation without another topic RPC");
            }
            serde_json::from_str::<SourceInput>(&raw)?
        } else {
            source
        };
        let (mut instruction, _) = super::interaction::admit_on(
            &tx,
            &source,
            SessionKey::new(entry.chat_id, Some(topic)),
            RequestRelation::New,
            &self.instance_id,
        )?;
        // The new topic may be born on another harness than Codex
        // (`new_topic_harness`): its first input is for the one that serves it.
        if let (Some((harness, body)), Some(selected)) =
            (route, instruction.target_execution.as_mut())
        {
            selected.harness = harness;
            selected.body = Some(body.clone());
            selected.native_session = None;
            tx.execute(
                "UPDATE interaction_instructions SET doc=?2 WHERE id=?1",
                params![instruction.id, serde_json::to_string(&instruction)?],
            )?;
        }
        tx.execute("INSERT INTO interaction_enrollments(human_id,entry_chat,entry_topic,target_topic,session_id,name,creation_id) VALUES(?1,?2,?3,?4,?5,?6,?7)",params![human,entry.chat_id,entry.thread_id,topic,session,if d["name"].as_str().is_some_and(|name|name.contains(' ')) {format!("t{topic}")} else {d["name"].as_str().context("Missing retained name")?.to_owned()},id])?;
        tx.execute(
            "UPDATE interaction_creations SET phase='ready',topic_session_id=?2,
               topic_release_ready=CASE WHEN json_extract(doc,'$.context.topic_workspace_root') IS NULL THEN 1 ELSE 0 END
             WHERE id=?1",
            params![id,session],
        )?;
        tx.commit()?;
        Ok(instruction)
    }

    pub(crate) fn release_controller_creation(&self, id: &str, human: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        anyhow::ensure!(
            conn.execute(
                "UPDATE interaction_creations SET topic_release_ready=1
             WHERE id=?1 AND human_id=?2 AND instance_id=?3 AND phase='ready'
               AND json_extract(doc,'$.kind') IS NOT 'telegram_topic'",
                params![id, human, self.instance_id],
            )? == 1,
            "Controller topic release has no current binding"
        );
        Ok(())
    }

    pub fn interaction_creation_context(
        &self,
        key: SessionKey,
        human: i64,
    ) -> Result<Option<Value>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let doc:Option<String>=conn.query_row("SELECT c.doc FROM interaction_enrollments e JOIN interaction_creations c ON c.id=e.creation_id JOIN sessions s ON s.id=e.session_id WHERE e.human_id=?1 AND s.creator_user_id=?1 AND s.chat_id=?2 AND s.thread_id=?3",params![human,key.chat_id,key.thread_id],|r|r.get(0)).optional()?;
        doc.map(|d| {
            let mut context = serde_json::from_str::<Value>(&d)?["context"].clone();
            if context["empty_profile"].is_object() {
                return Ok(Value::Null);
            }
            if let Some(object) = context.as_object_mut() {
                object.remove("independent_workspace");
                object.remove("topic_workspace_root");
            }
            Ok(context)
        })
        .transpose()
        .map(|value| value.filter(|context| !context.is_null()))
    }
}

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

type CreationOriginal = (SourceInput, Option<crate::telegram::Message>, Option<Value>);

#[allow(clippy::too_many_arguments)]
fn creation_original_on(
    conn: &Connection,
    entry: SessionKey,
    human: i64,
    native: &str,
    reference: &InputReference,
    channel: &str,
    allow_relay: bool,
    committed: bool,
) -> Result<CreationOriginal> {
    if allow_relay
        && let Some((source, message, receipt)) =
            super::session_requests::relayed_telegram_original_on(
                conn, human, entry, None, reference,
            )?
    {
        let (_, current_native) = super::presentation::entry_on(conn, human, entry)?;
        anyhow::ensure!(current_native == native, "Creation entry changed");
        super::matrix::unclaimed_on(
            conn,
            human,
            &source.channel,
            &source.event_id,
            source.update_id,
        )?;
        return Ok((source, Some(message), Some(receipt)));
    }
    let (source, message) =
        super::dialogue::original_on(conn, entry, human, native, reference, channel, committed)?;
    Ok((source, message, None))
}

fn bound_creation_entry_on(conn: &Connection, entry: SessionKey, human: i64) -> Result<String> {
    let (_, native) = super::presentation::entry_on(conn, human, entry)?;
    anyhow::ensure!(!native.is_empty(), "Creation entry has no native binding");
    Ok(native)
}

/// A local owner selects a directly incorporated Telegram original from one
/// owned source topic. The integrating entry still owns the new topic.
fn direct_creation_original_on(
    conn: &Connection,
    entry: SessionKey,
    origin: SessionKey,
    human: i64,
    reference: &InputReference,
    channel: &str,
) -> Result<(SourceInput, Option<crate::telegram::Message>)> {
    let update = reference
        .update()
        .context("A direct Telegram original is required")?;
    anyhow::ensure!(
        origin.chat_id == entry.chat_id
            && origin.thread_id > 0
            && channel.starts_with("telegram:")
            && !channel.ends_with(":0")
            && !super::stopping::fenced_on(conn, origin)?
            && !super::stopping::fenced_on(conn, entry)?
            && !super::maintenance_writer_held_on(conn, origin)?
            && !super::maintenance_writer_held_on(conn, entry)?,
        "Original topic is unavailable for owner creation"
    );
    let parent: Option<String> = conn
        .query_row(
            "SELECT i.id
         FROM interaction_direct_parents direct
         JOIN interaction_instructions i ON i.id=direct.instruction
         JOIN interaction_sources x ON x.id=i.input_id
         JOIN native_input_receipts n ON n.update_id=x.update_id
           AND n.native_thread=json_extract(i.doc,'$.native_thread')
           AND n.native_turn=json_extract(i.doc,'$.native_turn')
         WHERE x.update_id=?1 AND x.human_id=?2 AND x.origin_chat=?3 AND x.origin_thread=?4
           AND x.channel=?5 AND i.phase='accepted'
           AND NOT EXISTS(SELECT 1 FROM interaction_session_withdrawals w
                          WHERE w.parent_instruction=i.id)",
            params![update, human, origin.chat_id, origin.thread_id, channel],
            |row| row.get(0),
        )
        .optional()?;
    let Some(parent) = parent else {
        return direct_portable_creation_original_on(conn, origin, human, update, channel);
    };
    let original = super::session_requests::instruction_on(conn, &parent, human)?;
    anyhow::ensure!(
        original.target == origin
            && super::session_requests::bound_accepted_original_turn_on(conn, &original)?,
        "Original topic rebound after the retained input"
    );
    let native = bound_creation_entry_on(conn, origin, human)?;
    let (source, message) =
        super::dialogue::original_on(conn, origin, human, &native, reference, channel, false)?;
    anyhow::ensure!(
        message
            .as_ref()
            .and_then(|message| message.from.as_ref())
            .is_some_and(|user| user.id == human && !user.is_bot),
        "Actual human input required"
    );
    Ok((source, message))
}

/// A routed Claude root keeps durable native acceptance on its exact instruction
/// and turn, rather than in the Codex direct-parent receipt tables. An original
/// steered into a running Claude turn holds the native steer receipt instead:
/// accepted on that turn under its root's anchor (`gateway:claude:ROOT`, see
/// `acknowledge_claude_steer`), the root being the turn's execution root.
fn direct_portable_creation_original_on(
    conn: &Connection,
    origin: SessionKey,
    human: i64,
    update: i64,
    channel: &str,
) -> Result<(SourceInput, Option<crate::telegram::Message>)> {
    let (parent, payload, steered): (String, String, bool) = conn
        .query_row(
            "SELECT i.id, u.payload_json, r.value<>json_quote(i.id) FROM interaction_sources x
             JOIN interaction_instructions i ON i.input_id=x.id
             JOIN incoming_updates u ON u.update_id=x.update_id
             JOIN sessions s ON s.id=i.session_id AND s.creator_user_id=x.human_id
             JOIN users h ON h.tg_user_id=s.creator_user_id AND h.allowed=1
             JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn')
               AND t.session_id=s.id AND t.from_user_id=s.creator_user_id
             JOIN bot_state r ON r.key='execution_root:'||t.id
             WHERE x.update_id=?1 AND x.human_id=?2 AND x.channel=?3
               AND x.origin_chat=?4 AND x.origin_thread=?5
               AND s.chat_id=x.origin_chat AND s.thread_id=x.origin_thread
               AND t.execution_harness='claude' AND i.phase='accepted'
               AND ((r.value=json_quote(i.id) AND json_extract(i.doc,'$.native_input_accepted')=1)
                 OR (r.value<>json_quote(i.id)
                     AND json_extract(i.doc,'$.native_turn')='gateway:claude:'||json_extract(r.value,'$')
                     AND EXISTS(SELECT 1 FROM interaction_instructions root
                                WHERE root.id=json_extract(r.value,'$') AND root.session_id=s.id
                                  AND json_extract(root.doc,'$.local_turn')=t.id
                                  AND json_extract(root.doc,'$.native_thread')=t.native_thread_id)))
               AND json_extract(i.doc,'$.native_thread')=t.native_thread_id
               AND json_extract(u.payload_json,'$.direct_human_text')=1
               AND u.forwarded_origin_json IS NULL AND u.media_group_id IS NULL
               AND NOT EXISTS(SELECT 1 FROM interaction_session_authors a WHERE a.input_id=x.id)
               AND NOT EXISTS(SELECT 1 FROM interaction_session_withdrawals w
                              WHERE w.parent_instruction=i.id)",
            params![update, human, channel, origin.chat_id, origin.thread_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .context("Direct original has no current accepted native receipt")?;
    let instruction = super::session_requests::instruction_on(conn, &parent, human)?;
    let bound = if steered {
        steered_original_turn_on(conn, &instruction)?
    } else {
        super::session_requests::bound_accepted_original_turn_on(conn, &instruction)?
    };
    anyhow::ensure!(
        instruction.target == origin && bound,
        "Original topic rebound after the retained input"
    );
    anyhow::ensure!(
        claude_receipt_current_on(conn, &instruction)?,
        "Direct original's native session was renewed"
    );
    let source = super::routing::source_on(conn, &parent, human)?;
    let captured = crate::telegram::Update::from_journal(&payload, None)?;
    let message = captured.message.context("Original message missing")?;
    anyhow::ensure!(
        captured.update_id == update
            && captured.direct_human_text
            && captured.forwarded_origin.is_none()
            && message
                .from
                .as_ref()
                .is_some_and(|user| user.id == human && !user.is_bot)
            && message.chat.id == origin.chat_id
            && message.message_thread_id == Some(origin.thread_id)
            && source.origin.message_id == Some(message.message_id)
            && (source.transcription.is_some() || message.text.as_deref() == Some(&source.text)),
        "Portable root does not match the captured human original"
    );
    super::matrix::unclaimed_on(conn, human, channel, &source.event_id, Some(update))?;
    Ok((source, Some(message)))
}

/// The Claude turn a steered original was accepted into is still the topic's
/// current binding: its session, native thread and entry generation.
fn steered_original_turn_on(
    conn: &Connection,
    instruction: &crate::interaction::Instruction,
) -> Result<bool> {
    Ok(
        instruction.phase == crate::interaction::TransportPhase::Accepted
            && conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM turns t
                JOIN conversation_entry_generations g ON g.session_id=t.session_id
                WHERE t.id=?1 AND t.session_id=?2 AND t.native_thread_id=?3
                  AND t.execution_harness='claude' AND t.execution_generation=g.generation
                  AND t.status IN ('running','completed','failed'))",
                params![
                    instruction.local_turn,
                    instruction.target_session,
                    instruction.native_thread
                ],
                |row| row.get(0),
            )?
            && super::interaction::target_execution_allowed_on(conn, instruction)?,
    )
}

/// A Claude receipt is valid while its native session is still the topic's
/// current one (M5 review r5): read in the creation's own transaction, the
/// latest Claude turn of the current generation is in the receipt's native
/// session, and no renewal was recorded at or after the receipt's turn. A
/// renewal invalidates it from the moment it is recorded, before the
/// successor session answers; later turns of the same session do not.
fn claude_receipt_current_on(
    conn: &Connection,
    instruction: &crate::interaction::Instruction,
) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM turns t
            JOIN conversation_entry_generations g ON g.session_id=t.session_id
            WHERE t.id=?1 AND t.session_id=?2 AND t.native_thread_id=?3
              AND t.execution_harness='claude' AND t.execution_generation=g.generation
              AND NOT EXISTS(SELECT 1 FROM claude_native_renewals r
                             WHERE r.session_id=t.session_id AND r.generation=g.generation
                               AND r.predecessor_turn>=t.id)
              AND (SELECT p.native_thread_id FROM turns p
                    WHERE p.session_id=t.session_id AND p.execution_generation=g.generation
                      AND p.execution_harness='claude' AND p.native_thread_id IS NOT NULL
                    ORDER BY p.id DESC LIMIT 1)=t.native_thread_id)",
        params![
            instruction.local_turn,
            instruction.target_session,
            instruction.native_thread
        ],
        |row| row.get(0),
    )?)
}

#[allow(clippy::too_many_arguments)]
fn selected_creation_original_on(
    conn: &Connection,
    entry: SessionKey,
    human: i64,
    native: &str,
    reference: &InputReference,
    context: &Value,
    allow_relay: bool,
    committed: bool,
) -> Result<CreationOriginal> {
    let Some(origin) = context.get("owner_direct_origin") else {
        return creation_original_on(
            conn,
            entry,
            human,
            native,
            reference,
            "",
            allow_relay,
            committed,
        );
    };
    anyhow::ensure!(
        context["empty_profile"].is_object()
            && bound_creation_entry_on(conn, entry, human)? == native,
        "Owner creation needs an empty profile and its current integrating entry"
    );
    let origin = serde_json::from_value(origin.clone())?;
    let channel = context["owner_direct_channel"]
        .as_str()
        .context("Missing direct source channel")?;
    let (source, message) =
        direct_creation_original_on(conn, entry, origin, human, reference, channel)?;
    Ok((source, message, None))
}

fn eligible(conn: &Connection, operation: &Value) -> Result<()> {
    let d = &operation["intent"];
    if d["kind"] == "telegram_topic" {
        return eligible_direct_topic(conn, d);
    }
    let key: SessionKey = serde_json::from_value(d["entry"].clone())?;
    let reference: InputReference = serde_json::from_value(d["input_update"].clone())?;
    let (original, _, relay) = selected_creation_original_on(
        conn,
        key,
        d["human"].as_i64().context("Missing human")?,
        d["entry_native"].as_str().context("Missing native")?,
        &reference,
        &d["context"],
        d["original_relay"].is_object(),
        true,
    )?;
    if let Some(frozen) = d.get("original_relay") {
        anyhow::ensure!(
            relay.as_ref() == Some(frozen) && d["original_channel"] == original.channel,
            "Exact creation relay authority changed"
        );
    }
    eligible_original(conn, operation, original)
}

fn eligible_direct_topic(conn: &Connection, intent: &Value) -> Result<()> {
    let entry: SessionKey = serde_json::from_value(intent["entry"].clone())?;
    let human = intent["human"].as_i64().context("Missing human")?;
    let update = intent["input_update"]
        .as_i64()
        .context("Missing Telegram update")?;
    let text: Option<Option<String>> = conn
        .query_row(
            "SELECT json_extract(i.payload_json,'$.message.text') FROM incoming_updates i
           JOIN sessions s ON s.chat_id=?2 AND s.thread_id=?3 AND s.creator_user_id=?4
           JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
           JOIN bot_state e ON e.key='stop_input_epoch:'||i.update_id
           LEFT JOIN bot_state current ON current.key='stop_admission_epoch:'||u.tg_user_id
           WHERE i.update_id=?1 AND e.value=COALESCE(current.value,'initial')
             AND json_extract(i.payload_json,'$.direct_human_text')=1
             AND json_extract(i.payload_json,'$.message.from.id')=?4
             AND json_extract(i.payload_json,'$.message.chat.id')=?2
             AND COALESCE(json_extract(i.payload_json,'$.message.message_thread_id'),0)=?3",
            params![update, entry.chat_id, entry.thread_id, human],
            |r| r.get(0),
        )
        .optional()?;
    let owned = text
        .flatten()
        .and_then(|text| crate::telegram::normalize_command(&text, None))
        .is_some_and(|(command, args)| {
            matches!(command.as_str(), "/topic" | "/new-topic" | "/new_topic")
                && (args.is_empty() || intent["name"] == args)
        });
    anyhow::ensure!(
        owned
            && !super::stopping::fenced_on(conn, entry)?
            && !super::maintenance_writer_held_on(conn, entry)?,
        "Original topic command is unavailable"
    );
    Ok(())
}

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
/// new-topic harness): the per-session route resolution, on a connection
/// (core M4 review r10: R3's import resolves routes as the live engine does).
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
    // Born on the new engine (#1778): the paired human's too, with no native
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
    fn topic_setup_admission_and_offset_survive_restart_without_replaying_claimed_input() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let entry = SessionKey::new(100, Some(12));
        let topic = SessionKey::new(100, Some(13));
        let folder = defaults.cwd.join("Design--100-13");
        let original = |id, thread, text| -> crate::telegram::Update {
            serde_json::from_value(
                json!({"update_id": id, "direct_human_text": true, "message": {
                    "message_id": id, "message_thread_id": thread,
                    "from": {"id": 100, "is_bot": false, "first_name": "Human"},
                    "chat": {"id": 100, "type": "private"}, "text": text,
                }}),
            )
            .unwrap()
        };
        let first = original(43, 13, "Keep my exact first input.");
        {
            let store = Store::open(file.path(), &[100], &defaults).unwrap();
            store.ensure_session(entry, 100, &defaults).unwrap();
            store
                .admit_update(&original(42, 12, "/topic Design"))
                .unwrap();
            let (op, _) = store
                .prepare_direct_topic(entry, 100, 42, ("Design", false), 100, Some(&defaults.cwd))
                .unwrap()
                .unwrap();
            let id = op["id"].as_str().unwrap();
            store.interaction_creation_start(id, 100).unwrap();
            store.interaction_creation_topic(id, 100, 13).unwrap();
            assert!(
                store.admit_telegram_update(&first).unwrap()
                    == TelegramUpdateAdmission::HeldForTopic
            );
            assert_eq!(store.last_update_id().unwrap(), Some(43));
            assert!(store.begin_update(43).is_err());
        }
        {
            let store = Store::open(file.path(), &[100], &defaults).unwrap();
            assert!(store.claim_creation_update(topic).unwrap().is_none());
            let stop = original(44, 13, "/stop status");
            assert!(
                store.admit_telegram_update(&stop).unwrap() == TelegramUpdateAdmission::Dispatch
            );
            assert!(!store.begin_creation_aware_update(&stop).unwrap());
            store.finish_update_dispatch(44, true).unwrap();
            let mut template = store.ensure_session(topic, 100, &defaults).unwrap();
            template.cwd = folder.clone();
            store
                .reserve_topic_folder(topic, 100, &folder, None)
                .unwrap();
            let (op, claimed) = store
                .claim_creation_resume(
                    entry,
                    100,
                    42.into(),
                    &tokio_util::sync::CancellationToken::new(),
                    true,
                )
                .unwrap();
            assert!(claimed);
            store
                .apply_new_topic_folder_template(
                    topic,
                    &template,
                    100,
                    &folder,
                    &defaults.cwd,
                    op["id"].as_str(),
                )
                .unwrap();
        }
        {
            let store = Store::open(file.path(), &[100], &defaults).unwrap();
            assert_eq!(store.ready_creation_update_topics().unwrap(), vec![topic]);
            let retained = store.claim_creation_update(topic).unwrap().unwrap();
            assert_eq!(
                serde_json::to_value(retained).unwrap(),
                serde_json::to_value(&first).unwrap()
            );
            assert_eq!(store.get_session(topic).unwrap().unwrap().cwd, folder);
        }
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        assert!(store.ready_creation_update_topics().unwrap().is_empty());
        assert!(store.claim_creation_update(topic).unwrap().is_none());
        assert!(store.admit_telegram_update(&first).unwrap() == TelegramUpdateAdmission::Duplicate);
    }

    fn uncertain_receipt_fixture() -> (tempfile::NamedTempFile, Store, SessionKey, String) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults).unwrap();
        let entry = SessionKey::new(100, Some(1));
        let session = store.ensure_session(entry, 100, &defaults).unwrap();
        store
            .set_session_codex_thread(entry, "entry-native")
            .unwrap();
        let update:crate::telegram::Update=serde_json::from_value(json!({"update_id":20,"message":{"message_id":20,"message_thread_id":1,"from":{"id":100,"is_bot":false,"first_name":"Human"},"chat":{"id":100,"type":"private"},"text":"Start a distinct new task"}})).unwrap();
        store.admit_update(&update).unwrap();
        store.begin_update(20).unwrap();
        store.mark_update_queued(20).unwrap();
        let turn = store
            .record_turn_started(
                session.id,
                &TurnRequest {
                    session_key: entry,
                    from_user_id: 100,
                    prompt: "runtime".into(),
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
        store.link_update_turn(20, turn).unwrap();
        let (op, _) = store
            .interaction_prepare_creation(
                entry,
                100,
                "entry-native",
                20,
                "Gamma",
                "Distinct task",
                &json!({"sources":[]}),
                &tokio_util::sync::CancellationToken::new(),
            )
            .unwrap();
        let id = op["id"].as_str().unwrap().to_owned();
        store.interaction_creation_start(&id, 100).unwrap();
        store.interaction_creation_suspend(&id, 100).unwrap();
        let event:crate::telegram::Update=serde_json::from_value(json!({"update_id":22,"message":{"message_id":30,"message_thread_id":77,"from":{"id":888,"is_bot":true,"first_name":"Bot"},"chat":{"id":100,"type":"private"},"forum_topic_created":{"name":"Gamma","icon_color":7322096}}})).unwrap();
        store.admit_update(&event).unwrap();
        (file, store, entry, id)
    }

    #[test]
    fn creation_retry_keeps_the_original_workspace_selection() {
        let (_file, store, entry, id) = uncertain_receipt_fixture();
        let (retained, fresh) = store
            .interaction_prepare_creation(
                entry,
                100,
                "entry-native",
                20,
                "Gamma",
                "Distinct task",
                &json!({"sources":[],"independent_workspace":"/alternate/workspace"}),
                &tokio_util::sync::CancellationToken::new(),
            )
            .unwrap();
        assert!(!fresh);
        assert_eq!(retained["id"], id);
        assert!(
            retained["intent"]["context"]
                .get("independent_workspace")
                .is_none()
        );
    }

    #[test]
    fn retained_own_bot_receipt_recovers_same_topic_and_original_once_across_restart() {
        let (file, store, entry, id) = uncertain_receipt_fixture();
        assert!(
            store
                .interaction_creation_reconcile(&id, 101, 888, 22, &[])
                .is_err()
        );
        assert!(
            store
                .interaction_creation_reconcile(&id, 100, 999, 22, &[])
                .is_err()
        );
        assert!(
            store
                .interaction_creation_reconcile(&id, 100, 888, 19, &[])
                .is_err()
        );
        assert!(
            store
                .interaction_creation_reconcile(&id, 100, 888, 22, &[77])
                .is_err()
        );
        let original = store.interaction_creation(&id, 100).unwrap()["intent"].clone();
        let (op, fresh) = store
            .interaction_creation_reconcile(&id, 100, 888, 22, &[])
            .unwrap();
        assert!(fresh);
        assert_eq!(op["phase"], "retained_topic");
        assert_eq!(op["topic"], 77);
        assert_eq!(op["intent"], original);
        assert_eq!(op["receipt_evidence"]["rpc_response_observed"], false);
        drop(store);
        let store =
            Store::open(file.path(), &[100, 101], &super::super::tests::defaults()).unwrap();
        assert!(
            !store
                .interaction_creation_reconcile(&id, 100, 888, 22, &[])
                .unwrap()
                .1
        );
        assert!(
            store
                .interaction_creation_reconcile(&id, 100, 888, 23, &[])
                .is_err()
        );
        assert!(store.interaction_creation_start(&id, 100).is_err());
        assert!(
            store
                .interaction_creation_resume(
                    entry,
                    100,
                    20,
                    &tokio_util::sync::CancellationToken::new()
                )
                .unwrap()
                .1
        );
        let target = SessionKey::new(100, Some(77));
        store
            .ensure_session(target, 100, &super::super::tests::defaults())
            .unwrap();
        let mut template = store.get_session(entry).unwrap().unwrap();
        template.codex_thread_id = None;
        template.force_fresh_thread = true;
        template.session_title = Some("Gamma".into());
        store
            .apply_empty_session_template(target, &template, 100)
            .unwrap();
        let i = store
            .interaction_creation_finish(&id, 100, "telegram:fixture", None)
            .unwrap();
        assert_eq!(i.text, "Start a distinct new task");
        assert_eq!(i.target, target);
        assert!(
            !store
                .interaction_creation_reconcile(&id, 100, 888, 22, &[])
                .unwrap()
                .1
        );
        assert_eq!(
            store.interaction_creation(&id, 100).unwrap()["instructions"][0]["id"],
            i.id
        );
        assert!(
            store
                .interaction_creation_finish(&id, 100, "telegram:fixture", None)
                .is_err()
        );
    }

    #[test]
    fn retained_receipt_refuses_ambiguous_events_existing_targets_and_rebound_original() {
        for case in ["duplicate_event", "existing_target", "rebound", "held"] {
            let (_file, store, entry, id) = uncertain_receipt_fixture();
            match case {
                "duplicate_event" => {
                    let mut conn = store.conn.lock().unwrap();
                    let tx = conn.transaction().unwrap();
                    tx.execute("INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at) SELECT 23,json_set(payload_json,'$.update_id',23,'$.message.message_id',31,'$.message.message_thread_id',78),status,instance_id,updated_at FROM incoming_updates WHERE update_id=22",[]).unwrap();
                    tx.commit().unwrap();
                }
                "existing_target" => {
                    store
                        .ensure_session(
                            SessionKey::new(100, Some(77)),
                            101,
                            &super::super::tests::defaults(),
                        )
                        .unwrap();
                }
                "rebound" => {
                    store
                        .set_session_codex_thread(entry, "other-native")
                        .unwrap();
                }
                "held" => {
                    store.stop_begin(100, "receipt-test-stop").unwrap();
                }
                _ => unreachable!(),
            }
            assert!(
                store
                    .interaction_creation_reconcile(&id, 100, 888, 22, &[])
                    .is_err(),
                "{case}"
            );
            let op = store.interaction_creation(&id, 100).unwrap();
            assert!(op["topic"].is_null());
            assert_eq!(op["phase"], "uncertain");
            assert!(op["receipt_evidence"].is_null());
        }
    }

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
            telegram_ingress: false,
            telegram_projection: false,
            telegram_entry_projection: false,
            native_workflow_returns: false,
            native_routed_returns: false,
            artifact_store: None,
            private_projection: None,
            alerts_repair: None,
            max_active_workers: 2,
            arbiter_topics: vec![],
            general_harness: None,
            new_topic_harness: None,
            daimon_name: None,
            work_record: None,
            idle_status_card_seconds: None,
            discover_owned_sessions: false,
            observer_model: None,
            independent_topic_workspace: None,
            topic_workspace_root: None,
            expression_pack: None,
            observer_reasoning_effort: None,
            matrix_targets: None,
            matrix_transport: None,
            claude_foreground: None,
            claude_quota_resume_topics: Default::default(),
            muse_quota_resume_topics: Default::default(),
            antigravity_quota_resume_topics: Default::default(),
            original_delivery: Default::default(),
            supervision: Default::default(),
            repetition_guard: Default::default(),
            _retired_handoff_acknowledgement_topics: serde::de::IgnoredAny,
            _retired_provider_fallback: serde::de::IgnoredAny,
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
            telegram_ingress: false,
            telegram_projection: false,
            telegram_entry_projection: false,
            native_workflow_returns: false,
            native_routed_returns: false,
            artifact_store: None,
            private_projection: None,
            alerts_repair: None,
            max_active_workers: 2,
            arbiter_topics: vec![],
            general_harness: None,
            new_topic_harness: None,
            daimon_name: None,
            work_record: None,
            idle_status_card_seconds: None,
            discover_owned_sessions: false,
            observer_model: None,
            independent_topic_workspace: None,
            topic_workspace_root: None,
            expression_pack: None,
            observer_reasoning_effort: None,
            matrix_targets: None,
            matrix_transport: None,
            claude_foreground: None,
            claude_quota_resume_topics: Default::default(),
            muse_quota_resume_topics: Default::default(),
            antigravity_quota_resume_topics: Default::default(),
            original_delivery: Default::default(),
            supervision: Default::default(),
            repetition_guard: Default::default(),
            _retired_handoff_acknowledgement_topics: serde::de::IgnoredAny,
            _retired_provider_fallback: serde::de::IgnoredAny,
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

    #[test]
    fn standalone_creation_retains_one_local_destination_across_restart() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let entry = SessionKey::new(100, Some(1));
        let source = store.ensure_session(entry, 100, &defaults).unwrap();
        store
            .set_session_codex_thread(entry, "entry-native")
            .unwrap();
        let update:crate::telegram::Update=serde_json::from_value(json!({"update_id":20,"message":{"message_id":20,"message_thread_id":1,"from":{"id":100,"is_bot":false,"first_name":"Human"},"chat":{"id":100,"type":"private"},"text":"Start a distinct new task"}})).unwrap();
        store.admit_update(&update).unwrap();
        store.begin_update(20).unwrap();
        store.mark_update_queued(20).unwrap();
        let turn = store
            .record_turn_started(
                source.id,
                &TurnRequest {
                    session_key: entry,
                    from_user_id: 100,
                    prompt: "Runtime envelope differs from original".into(),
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
        store.link_update_turn(20, turn).unwrap();
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        let prepare = |token: &tokio_util::sync::CancellationToken| {
            store.interaction_prepare_creation(
                entry,
                100,
                "entry-native",
                20,
                "Gamma",
                "This is a distinct task",
                &json!({"sources":[]}),
                token,
            )
        };
        assert!(prepare(&token).is_err());
        let token = tokio_util::sync::CancellationToken::new();
        let (intent, fresh) = prepare(&token).unwrap();
        assert!(fresh);
        let id = intent["id"].as_str().unwrap();
        assert!(!prepare(&token).unwrap().1);

        // Reserve against both current sessions and other retained creations.
        store
            .ensure_session(SessionKey::new(100, Some(90)), 100, &defaults)
            .unwrap();
        assert!(
            store
                .interaction_creation_local_topic(id, 101, &[100], |_| Ok(None))
                .is_err()
        );
        let topic = store
            .interaction_creation_local_topic(id, 100, &[100], |_| Ok(None))
            .unwrap();
        assert_eq!(topic, 101);
        assert!(
            store
                .get_session(SessionKey::new(100, Some(100)))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .interaction_creation_local_topic(id, 100, &[100], |_| Ok(None))
                .unwrap(),
            topic
        );
        store.interaction_creation_suspend(id, 100).unwrap();
        assert_eq!(
            store.interaction_creation(id, 100).unwrap()["phase"],
            "retained_topic"
        );
        assert!(
            store
                .interaction_creation_local_topic(id, 100, &[100], |_| Ok(None))
                .is_err()
        );
        let id = id.to_owned();
        drop(store);
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let (retained, claimed) = store
            .interaction_creation_resume(entry, 100, 20, &token)
            .unwrap();
        assert!(claimed);
        assert_eq!(retained["topic"], topic);
        assert_eq!(
            store
                .interaction_creation_local_topic(&id, 100, &[100], |_| Ok(None))
                .unwrap(),
            topic
        );
        let key = SessionKey::new(100, Some(topic));
        store.ensure_session(key, 100, &defaults).unwrap();
        let mut template = source;
        template.codex_thread_id = None;
        template.force_fresh_thread = true;
        template.session_title = Some("Gamma".into());
        store
            .apply_empty_session_template(key, &template, 100)
            .unwrap();
        let instruction = store
            .interaction_creation_finish(&id, 100, "unused-disabled-telegram", None)
            .unwrap();
        assert_eq!(instruction.text, "Start a distinct new task");
        assert_eq!(instruction.target, key);
        assert_eq!(
            store.interaction_creation(&id, 100).unwrap()["phase"],
            "ready"
        );
        assert!(
            store
                .interaction_creation_local_topic(&id, 100, &[100], |_| Ok(None))
                .is_err()
        );
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":100,"name":"Existing"}]
        }))
        .unwrap();
        let profile = store.interaction_profile(&cfg).unwrap();
        assert_eq!(
            profile.resolve("Existing"),
            vec![SessionKey::new(100, Some(100))]
        );
        assert_eq!(profile.resolve("Gamma"), vec![key]);
    }

    #[test]
    fn creation_after_dispatch_preserves_source_and_only_adds_its_topic() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let entry = SessionKey::new(100, Some(1));
        let source = store.ensure_session(entry, 100, &defaults).unwrap();
        store
            .set_session_codex_thread(entry, "entry-native")
            .unwrap();
        let update:crate::telegram::Update=serde_json::from_value(json!({"update_id":20,"message":{"message_id":20,"message_thread_id":1,"from":{"id":100,"is_bot":false,"first_name":"Human"},"chat":{"id":100,"type":"private"},"text":"Start a distinct new task"}})).unwrap();
        store.admit_update(&update).unwrap();
        store.begin_update(20).unwrap();
        store.mark_update_queued(20).unwrap();
        let turn = store
            .record_turn_started(
                source.id,
                &TurnRequest {
                    session_key: entry,
                    from_user_id: 100,
                    prompt: "Runtime envelope differs from original".into(),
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
        store.link_update_turn(20, turn).unwrap();

        let old = SessionKey::new(100, Some(7));
        let oldrow = store.ensure_session(old, 100, &defaults).unwrap();
        store.set_session_codex_thread(old, "old-native").unwrap();
        let input = SourceInput {
            telegram_files: vec![],
            telegram_album_members: Vec::new(),
            tribu_source: None,
            transcription: None,
            channel: "telegram:fixture".into(),
            event_id: "20".into(),
            update_id: Some(20),
            human_id: 100,
            target_sessions: vec![oldrow.id],
            origin: ReturnRoute {
                chat_id: 100,
                thread_id: 1,
                message_id: Some(20),
            },
            text: "Start a distinct new task".into(),
        };
        let (first, fresh) = store
            .interaction_admit(&input, old, RequestRelation::New)
            .unwrap();
        assert!(fresh);
        let frozen: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT doc FROM interaction_sources WHERE id=?1",
                [&first.input_id],
                |r| r.get(0),
            )
            .unwrap();
        let token = tokio_util::sync::CancellationToken::new();
        let prepare = || {
            store.interaction_prepare_creation(
                entry,
                100,
                "entry-native",
                20,
                "Identidad",
                "Distinct remaining identity clause; existing routed work stays put",
                &json!({"sources":[]}),
                &token,
            )
        };
        let (operation, fresh) = prepare().unwrap();
        assert!(fresh);
        let id = operation["id"].as_str().unwrap();
        assert!(operation["intent"]["prior_dispatch"].is_object());
        assert!(!prepare().unwrap().1);
        assert_eq!(
            store
                .interaction_admit(&input, old, RequestRelation::New)
                .unwrap()
                .0
                .id,
            first.id
        );
        let topic = store
            .interaction_creation_local_topic(id, 100, &[100], |_| Ok(None))
            .unwrap();
        let key = SessionKey::new(100, Some(topic));
        store.ensure_session(key, 100, &defaults).unwrap();
        let mut template = source;
        template.codex_thread_id = None;
        template.force_fresh_thread = true;
        template.session_title = Some("Identidad".into());
        store
            .apply_empty_session_template(key, &template, 100)
            .unwrap();
        let added = store
            .interaction_creation_finish(id, 100, "telegram:fixture", None)
            .unwrap();
        assert_eq!(added.input_id, first.input_id);
        assert_eq!(added.text, first.text);
        assert_eq!(added.target, SessionKey::new(100, Some(topic)));
        assert_ne!(added.id, first.id);
        assert_eq!(
            store
                .interaction_admit(&input, old, RequestRelation::New)
                .unwrap()
                .0
                .id,
            first.id
        );
        assert!(
            store
                .interaction_creation_finish(id, 100, "telegram:fixture", None)
                .is_err()
        );
        let outside = SessionKey::new(100, Some(999));
        let other = store.ensure_session(outside, 100, &defaults).unwrap();
        store
            .set_session_codex_thread(outside, "outside-native")
            .unwrap();
        assert!(
            store
                .interaction_admit(&input, outside, RequestRelation::New)
                .is_err()
        );
        let changed = SourceInput {
            target_sessions: vec![oldrow.id, other.id],
            ..input
        };
        assert!(
            store
                .interaction_admit(&changed, outside, RequestRelation::New)
                .is_err()
        );
        let after: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT doc FROM interaction_sources WHERE id=?1",
                [&first.input_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(after, frozen);
        assert_eq!(
            store.interaction_creation(id, 100).unwrap()["phase"],
            "ready"
        );
    }

    #[test]
    fn creation_reserves_one_plan_and_atomically_enrolls_original() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let entry = SessionKey::new(100, Some(1));
        let source = store.ensure_session(entry, 100, &defaults).unwrap();
        store
            .set_session_codex_thread(entry, "entry-native")
            .unwrap();
        let update:crate::telegram::Update=serde_json::from_value(json!({"update_id":20,"message":{"message_id":20,"message_thread_id":1,"from":{"id":100,"is_bot":false,"first_name":"Human"},"chat":{"id":100,"type":"private"},"text":"Start a distinct new task"}})).unwrap();
        store.admit_update(&update).unwrap();
        store.begin_update(20).unwrap();
        store.mark_update_queued(20).unwrap();
        let turn = store
            .record_turn_started(
                source.id,
                &TurnRequest {
                    session_key: entry,
                    from_user_id: 100,
                    prompt: "Runtime envelope differs from original".into(),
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
        store.link_update_turn(20, turn).unwrap();
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        let prepare = |token: &tokio_util::sync::CancellationToken| {
            store.interaction_prepare_creation(
                entry,
                100,
                "entry-native",
                20,
                "Gamma",
                "This is a distinct task",
                &json!({"sources":[]}),
                token,
            )
        };
        assert!(prepare(&token).is_err());
        let token = tokio_util::sync::CancellationToken::new();
        let (intent, fresh) = prepare(&token).unwrap();
        assert!(fresh);
        let id = intent["id"].as_str().unwrap();
        assert!(!prepare(&token).unwrap().1);
        let old = SessionKey::new(100, Some(7));
        let oldrow = store.ensure_session(old, 100, &defaults).unwrap();
        store.set_session_codex_thread(old, "old-native").unwrap();
        let input = SourceInput {
            telegram_files: vec![],
            telegram_album_members: Vec::new(),
            tribu_source: None,
            transcription: None,
            channel: "telegram:fixture".into(),
            event_id: "20".into(),
            update_id: Some(20),
            human_id: 100,
            target_sessions: vec![oldrow.id],
            origin: ReturnRoute {
                chat_id: 100,
                thread_id: 1,
                message_id: Some(20),
            },
            text: "Start a distinct new task".into(),
        };
        assert!(
            store
                .interaction_admit(&input, old, RequestRelation::New)
                .is_err(),
            "Original creation input became a different dispatch plan"
        );
        store.interaction_creation_suspend(id, 100).unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE incoming_updates SET status='undetermined' WHERE update_id=20",
                [],
            )
            .unwrap();
        assert!(
            store
                .interaction_entry_inputs(entry, 100, "entry-native", Some(20))
                .unwrap()
                .is_empty(),
            "Ordinary new dispatch accepted uncertain ingress"
        );
        let cancelled = tokio_util::sync::CancellationToken::new();
        cancelled.cancel();
        assert!(
            store
                .interaction_creation_resume(entry, 100, 20, &cancelled)
                .is_err()
        );
        assert_eq!(
            store
                .interaction_creation_for_input(entry, 100, 20)
                .unwrap()["phase"],
            "retained_unsent"
        );
        assert!(
            store
                .interaction_creation_resume(entry, 100, 20, &token)
                .unwrap()
                .1
        );
        assert!(
            !store
                .interaction_creation_resume(entry, 100, 20, &token)
                .unwrap()
                .1
        );
        store.interaction_creation_start(id, 100).unwrap();
        assert!(
            store.interaction_creation_start(id, 100).is_err(),
            "External topic mutation was replayed"
        );
        store.interaction_creation_topic(id, 100, 77).unwrap();
        store.interaction_creation_suspend(id, 100).unwrap();
        assert_eq!(
            store
                .interaction_creation_for_input(entry, 100, 20)
                .unwrap()["phase"],
            "retained_topic"
        );
        assert!(
            store
                .interaction_creation_resume(entry, 100, 20, &token)
                .unwrap()
                .1
        );
        assert!(
            !store
                .interaction_creation_resume(entry, 100, 20, &token)
                .unwrap()
                .1
        );

        let key = SessionKey::new(100, Some(77));
        store.ensure_session(key, 100, &defaults).unwrap();
        let mut template = source;
        template.codex_thread_id = None;
        template.force_fresh_thread = true;
        template.session_title = Some("Gamma".into());
        store
            .apply_empty_session_template(key, &template, 100)
            .unwrap();
        let instruction = store
            .interaction_creation_finish(id, 100, "telegram:fixture", None)
            .unwrap();
        assert_eq!(instruction.text, "Start a distinct new task");
        assert_eq!(instruction.target, key);
        assert!(
            !store
                .interaction_creation_resume(entry, 100, 20, &token)
                .unwrap()
                .1
        );
        let status = store
            .interaction_creation_for_input(entry, 100, 20)
            .unwrap();
        assert_eq!(status["instructions"][0]["id"], instruction.id);

        assert!(
            store
                .interaction_creation_finish(id, 100, "telegram:fixture", None)
                .is_err()
        );
        let cfg = InteractionConfig {
            human_id: 100,
            chat_id: 100,
            topic_id: 1,
            telegram_ingress: false,
            telegram_projection: false,
            telegram_entry_projection: false,
            native_workflow_returns: false,
            native_routed_returns: false,
            artifact_store: None,
            private_projection: None,
            alerts_repair: None,
            max_active_workers: 2,
            arbiter_topics: vec![],
            general_harness: None,
            new_topic_harness: None,
            daimon_name: None,
            work_record: None,
            idle_status_card_seconds: None,
            discover_owned_sessions: false,
            observer_model: None,
            independent_topic_workspace: None,
            topic_workspace_root: None,
            expression_pack: None,
            observer_reasoning_effort: None,
            matrix_targets: None,
            matrix_transport: None,
            claude_foreground: None,
            claude_quota_resume_topics: Default::default(),
            muse_quota_resume_topics: Default::default(),
            antigravity_quota_resume_topics: Default::default(),
            original_delivery: Default::default(),
            supervision: Default::default(),
            repetition_guard: Default::default(),
            _retired_handoff_acknowledgement_topics: serde::de::IgnoredAny,
            _retired_provider_fallback: serde::de::IgnoredAny,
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
                name: "Alpha".into(),
                topic_id: 7,
                harness: None,
            }],
        };
        assert_eq!(
            store.interaction_profile(&cfg).unwrap().resolve("Gamma"),
            vec![key]
        );
        let empty = InteractionConfig {
            targets: vec![],
            ..cfg.clone()
        };
        empty.validate().unwrap();
        assert_eq!(
            store.interaction_profile(&empty).unwrap().resolve("Gamma"),
            vec![key]
        );
        assert_eq!(
            store
                .interaction_creation_for_input(entry, 100, 20)
                .unwrap()["phase"],
            "ready"
        );
        assert!(
            store
                .interaction_creation_for_input(entry, 101, 20)
                .is_err()
        );
    }
}
