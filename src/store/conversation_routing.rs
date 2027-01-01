//! Explicit human selection reuses the existing immutable routing instructions.
use super::*;
use anyhow::bail;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationReply {
    pub source: String,
    pub revision: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub context_only: bool,
}
fn is_false(value: &bool) -> bool {
    !value
}
impl ConversationReply {
    pub(super) fn portable_quote_candidate(&self) -> bool {
        self.source.starts_with("delivery:") || self.source.starts_with("native:")
    }

    /// A selection Gateway routes itself, not context for a model: every
    /// reply that is not marked context-only (a topic view's session
    /// destination, a result card's session, the answer to a live question,
    /// a handoff acknowledgement).
    pub fn routes_by_gateway(&self) -> bool {
        !self.context_only
    }

    /// Whether it carries the answer to a live question or to a handoff.
    pub fn answers_question(&self) -> bool {
        self.routes_by_gateway()
            && (self.source.starts_with("request:") || self.source.starts_with("handoff-ack:"))
    }

    pub(super) fn handoff_question(&self) -> Option<i64> {
        let id = self.source.strip_prefix("handoff-ack:")?;
        let publication = id.parse::<i64>().ok()?;
        (!self.context_only && publication > 0 && publication.to_string() == id)
            .then_some(publication)
    }

    pub(super) fn validate_context(&self) -> Result<()> {
        let question = self
            .source
            .strip_prefix("request:")
            .or_else(|| self.source.strip_prefix("task:"))
            .is_some_and(|id| {
                id.len() == 32
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            });
        let delivery = self
            .source
            .strip_prefix("delivery:")
            .or_else(|| self.source.strip_prefix("input:"))
            .or_else(|| self.source.strip_prefix("matrix:"))
            .or_else(|| {
                self.context_only
                    .then(|| self.source.strip_prefix("matrix-inbox:"))
                    .flatten()
            })
            .or_else(|| {
                self.context_only
                    .then(|| self.source.strip_prefix("matrix-response:"))
                    .flatten()
            })
            .is_some_and(|id| Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id));
        let native = self.context_only
            && self.source.strip_prefix("native:").is_some_and(|id| {
                id.parse::<i64>()
                    .is_ok_and(|n| n > 0 && id == n.to_string())
            });
        let destination = !self.context_only
            && self
                .source
                .strip_prefix("session:")
                .is_some_and(|id| session_parts(id).is_ok());
        if !(question || delivery || native || destination || self.handoff_question().is_some())
            || self.revision.len() != 64
            || !self
                .revision
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            bail!("Invalid reported conversation context");
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationFocus {
    pub target: SessionKey,
    pub session: i64,
    pub native: Option<String>,
    #[serde(default)]
    pub retired: bool,
    pub requests: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationRouting {
    pub target: SessionKey,
    pub label: String,
    pub session: i64,
    pub selection: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_input: Option<crate::interaction::InputReference>,
    pub instruction: Option<String>,
    pub phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_limit: Option<crate::interaction::SubscriptionLimit>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub context_unavailable: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub goal_control_unavailable: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native_tool_declined: bool,
}
pub enum ConversationRouteAction {
    Worker(Box<crate::interaction::Instruction>, bool),
    Interrupt(SessionKey),
}
fn digest(value: Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}
fn input_focus_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    input: &ConversationInput,
) -> Result<Option<(ConversationReply, ConversationFocus)>> {
    let Some(instruction) = input.routing.as_ref().and_then(|r| r.instruction.as_ref()) else {
        return Ok(None);
    };
    let (session, native) = super::presentation::entry_on(conn, human, entry)?;
    if input.retired || input.entry != entry || input.session != session || input.native != native {
        return Ok(None);
    }
    let row:Option<(String,i64)>=conn.query_row("SELECT i.doc,s.id FROM interaction_instructions i JOIN interaction_sources x ON x.id=i.input_id JOIN sessions s ON s.id=i.session_id JOIN users u ON u.tg_user_id=s.creator_user_id WHERE i.id=?1 AND x.human_id=?2 AND x.channel='conversation' AND x.event_id=?3 AND s.creator_user_id=?2 AND u.allowed=1",params![instruction,human,input.id],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
    let Some((doc, target_session)) = row else {
        return Ok(None);
    };
    let i: crate::interaction::Instruction = serde_json::from_str(&doc)?;
    let focus = ConversationFocus {
        target: i.target,
        session: target_session,
        retired: false,
        native: conn.query_row(
            "SELECT codex_thread_id FROM sessions WHERE id=?1",
            [target_session],
            |r| r.get(0),
        )?,
        requests: i.requests,
    };
    Ok(Some((
        ConversationReply {
            context_only: false,
            source: format!("input:{}", input.id),
            revision: digest(json!([
                human,
                entry,
                session,
                super::presentation::entry_binding(conn, human, entry, session)?,
                input.id,
                instruction,
                focus.session,
                conn.query_row(
                    "SELECT generation FROM conversation_entry_generations WHERE session_id=?1",
                    [focus.session],
                    |r| r.get::<_, String>(0)
                )?,
                focus.requests
            ])),
        },
        focus,
    )))
}
pub(super) fn continuation_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    input: &ConversationInput,
) -> Result<Option<ConversationReply>> {
    Ok(input_focus_on(conn, human, entry, input)?.map(|(reply, _)| reply))
}
/// The destination of an owned session. One with no profile and no native
/// thread is a destination where the new core has it (`moved`, asked only
/// then) and that its admission takes: it starts there or was born there. The
/// new core keeps its own session of it. The reference is of the generation
/// here, so a change of owner or of generation refuses an earlier one.
fn destination_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    id: i64,
    moved: &dyn Fn(SessionKey) -> Result<bool>,
) -> Result<(ConversationReply, ConversationFocus, String)> {
    let (session, _) = super::presentation::entry_on(conn, human, entry)?;
    let entry_binding = super::presentation::entry_binding(conn, human, entry, session)?;
    let (chat, topic, native, label, starts): (i64, i64, Option<String>, Option<String>, bool) = conn.query_row(
        "SELECT s.chat_id,s.thread_id,CASE WHEN s.force_fresh_thread=0 THEN NULLIF(s.codex_thread_id,'') END,s.session_title,
         s.force_fresh_thread=1 OR EXISTS(SELECT 1 FROM bot_state b WHERE b.key='engine_flag_born:'||s.chat_id||':'||s.thread_id)
         FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id WHERE s.id=?1 AND s.creator_user_id=?2 AND u.allowed=1",
        params![id,human], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?.ok_or(ChoiceGone::Owner)?;
    let target = SessionKey::new(chat, Some(topic));
    if target == entry
        || super::stopping::fenced_on(conn, entry)?
        || super::stopping::fenced_on(conn, target)?
    {
        bail!("Selected session is unavailable for direct input");
    }
    let epoch = super::stopping::admission_epoch_on(conn, target)?;
    let profile = super::creation::empty_topic_profile_on(conn, target, human)?;
    let (revision, native) = if let Some(profile) = profile {
        let generation = super::presentation::entry_binding(conn, human, target, id)?;
        let (domain, native) = if profile.harness.is_portable() {
            ("portable-session-destination/v1", None)
        } else {
            // The initial selected destination remains valid as its first native
            // thread binds. Reset or replacement changes the generation.
            ("profiled-codex-session-destination/v1", native)
        };
        (
            digest(json!([
                domain,
                human,
                entry_binding,
                id,
                target,
                generation,
                profile,
                epoch
            ])),
            native,
        )
    } else if let Some(native) = native {
        (
            digest(json!([
                "session-destination/v1",
                human,
                entry_binding,
                id,
                target,
                native,
                epoch
            ])),
            Some(native),
        )
    } else if starts && moved(target)? {
        let generation = super::presentation::entry_binding(conn, human, target, id)?;
        (
            digest(json!([
                "new-core-session-destination/v1",
                human,
                entry_binding,
                id,
                target,
                generation,
                epoch
            ])),
            None,
        )
    } else {
        return Err(ChoiceGone::Destination.into());
    };
    Ok((
        ConversationReply {
            source: format!("session:{id}"),
            revision,
            context_only: false,
        },
        ConversationFocus {
            target,
            session: id,
            native,
            retired: false,
            requests: vec![],
        },
        label
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "Untitled session".into()),
    ))
}

// One session pin, optionally narrowed to the exact retained assistant message.
// The suffix is never a client file offset or permission to widen the feed.
fn session_parts(value: &str) -> Result<(i64, Option<i64>)> {
    let mut parts = value.split('/');
    let parse = |part: &str| -> Result<i64> {
        let id = part.parse::<i64>()?;
        if id <= 0 || part != id.to_string() {
            bail!("Invalid session source");
        }
        Ok(id)
    };
    let session = parse(parts.next().context("Missing session")?)?;
    let message = parts.next().map(parse).transpose()?;
    if parts.next().is_some() {
        bail!("Invalid session source");
    }
    Ok((session, message))
}
fn selected_destination_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    source: &str,
    moved: &dyn Fn(SessionKey) -> Result<bool>,
) -> Result<(ConversationReply, ConversationFocus, String)> {
    let (id, message) = session_parts(
        source
            .strip_prefix("session:")
            .context("Missing session source")?,
    )?;
    let (mut reference, focus, label) = destination_on(conn, human, entry, id, moved)?;
    if let Some(row) = message {
        let selected: (String,String,String,Option<String>,String)=conn.query_row(
            "SELECT m.native_thread,m.native_turn,m.item_id,m.phase,m.text FROM interaction_native_messages m JOIN turns t ON t.id=m.local_turn WHERE m.rowid=?1 AND t.session_id=?2 AND t.execution_harness='codex' AND m.native_thread=?3 AND COALESCE(m.phase,'final_answer') IN ('commentary','final_answer','final')",
            params![row,id,focus.native],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?.ok_or(ChoiceGone::Message)?;
        reference.source = format!("session:{id}/{row}");
        reference.revision = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&json!([
                "session-message/v1",
                reference.revision,
                row,
                selected
            ]))?)
        );
    }
    Ok((reference, focus, label))
}

pub(super) fn reply_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    reply: &ConversationReply,
    moved: &dyn Fn(SessionKey) -> Result<bool>,
) -> Result<ConversationFocus> {
    if reply.revision.len() != 64
        || !reply
            .revision
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        bail!("Invalid reply source revision");
    }
    if let Some(publication) = reply.handoff_question() {
        let selected = super::session_requests::acknowledgements::clarification_binding_on(
            conn,
            human,
            publication,
            Some(&reply.revision),
        )?
        .context("Selected handoff question is unavailable")?;
        return Ok(ConversationFocus {
            target: selected.target,
            session: selected.session,
            native: Some(selected.native),
            retired: false,
            requests: vec![],
        });
    }
    if reply.source.starts_with("session:") {
        reply.validate_context()?;
        let (expected, focus, _) =
            selected_destination_on(conn, human, entry, &reply.source, moved)?;
        if *reply != expected {
            bail!("Selected session destination changed");
        }
        return Ok(focus);
    }
    if let Some(id) = reply.source.strip_prefix("request:") {
        let snapshot = super::conversation_requests::read_on(conn, human, entry, id)?;
        if snapshot.item.source["kind"] != "question"
            || (!reply.context_only && snapshot.item.state != "pending")
        {
            bail!("Select a current native question");
        }
        return Ok(ConversationFocus {
            target: snapshot.key,
            session: conn.query_row(
                "SELECT id FROM sessions WHERE chat_id=?1 AND thread_id=?2",
                params![snapshot.key.chat_id, snapshot.key.thread_id],
                |r| r.get(0),
            )?,
            native: Some(snapshot.item.native_thread),
            retired: false,
            requests: vec![],
        });
    }
    if let Some(id) = reply.source.strip_prefix("input:") {
        let original = super::conversation_inputs::read_on(conn, id, human)?;
        let (expected, focus) = input_focus_on(conn, human, entry, &original)?
            .context("Original input cannot be continued")?;
        if expected != *reply {
            bail!("Selected original input changed");
        }
        return Ok(focus);
    }
    let source = super::presentation::source_on(conn, human, entry, &reply.source)?
        .context("Reply source unavailable")?;
    if !matches!(
        source["kind"].as_str(),
        Some("worker_result" | "worker_progress")
    ) || (!reply.context_only && source["revision"] != reply.revision)
    {
        bail!("Select the current worker result");
    }
    if reply.source.starts_with("native:") {
        if source["native_binding_current"] != true {
            bail!("Selected work session changed");
        }
        let target: SessionKey = serde_json::from_value(source["target"].clone())?;
        let (session,native):(i64,Option<String>)=conn.query_row(
            "SELECT s.id,s.codex_thread_id FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1 AND s.force_fresh_thread=0",
            params![target.chat_id,target.thread_id,human],|r|Ok((r.get(0)?,r.get(1)?)))?;
        return Ok(ConversationFocus {
            target,
            session,
            native,
            retired: false,
            requests: vec![],
        });
    }
    let request = source["request_id"]
        .as_str()
        .context("Reply request missing")?;
    let target: SessionKey = serde_json::from_value(source["target"].clone())?;
    let session=conn.query_row("SELECT r.session_id FROM interaction_requests r JOIN sessions s ON s.id=r.session_id WHERE r.id=?1 AND r.human_id=?2 AND s.creator_user_id=?2 AND s.chat_id=?3 AND s.thread_id=?4",params![request,human,target.chat_id,target.thread_id],|r|r.get(0))?;
    Ok(ConversationFocus {
        target,
        session,
        retired: false,
        native: conn.query_row(
            "SELECT codex_thread_id FROM sessions WHERE id=?1",
            [session],
            |r| r.get(0),
        )?,
        requests: serde_json::from_value(source["request_ids"].clone())?,
    })
}
fn save_on(conn: &Connection, input: &ConversationInput) -> Result<()> {
    conn.execute(
        "UPDATE conversation_inputs SET phase=?1,doc=?2 WHERE id=?3 AND human_id=?4",
        params![
            input.phase,
            serde_json::to_string(input)?,
            input.id,
            input.human
        ],
    )?;
    Ok(())
}
/// Every proof that the conversation a person chose is not that one any more:
/// the whole list. Only one of these cancels their message. Whatever else keeps
/// it from being decided (a hold, a read that fails, an error nobody foresaw)
/// only makes it wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChoiceGone {
    /// It has another owner, or theirs may not use it any more.
    Owner,
    /// The conversation they wrote from was renewed since.
    Entry,
    /// A Stop retired what had been given before it.
    Epoch,
    /// The chosen one was renewed, or is no destination any more.
    Destination,
    /// The message that they chose in it is gone.
    Message,
}
impl std::fmt::Display for ChoiceGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Owner => "Selected session has no such owner now",
            Self::Entry => "The conversation it was written from was renewed",
            Self::Epoch => "It was given before a Stop that retired it",
            Self::Destination => "Selected session is unavailable for direct input",
            Self::Message => "Selected message is gone",
        })
    }
}
impl std::error::Error for ChoiceGone {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConversationPin {
    /// It is the one that was chosen.
    Same,
    /// Something holds one of its ends for now.
    Held,
    Changed(ChoiceGone),
}

/// What is done with a message for a conversation that a person chose.
#[derive(Debug)]
pub(crate) enum ChoiceDecision {
    /// It goes on. `same` is false only for one that the journal already has,
    /// which is settled and moves nothing.
    Goes { same: bool },
    /// It waits here, marked so; with what could not be read, if that is why.
    Waits(Option<anyhow::Error>),
    /// It goes nowhere: it was cancelled here, for this proof, or it was
    /// settled or withdrawn before.
    Settled(Option<ChoiceGone>),
}

const CHOICE_WAITS: &str = "choice_waits:";

/// Whether the conversation that a person chose is still that one, with all of
/// it read from one state of the store.
fn choice_on(
    conn: &Connection,
    human: i64,
    instruction: &str,
    input: &ConversationInput,
    target: SessionKey,
    moved: &dyn Fn(SessionKey) -> Result<bool>,
) -> Result<ConversationPin> {
    for key in [input.entry, target] {
        if super::stopping::fenced_on(conn, key)? || super::maintenance_writer_held_on(conn, key)? {
            return Ok(ConversationPin::Held);
        }
    }
    match still_chosen_on(conn, human, instruction, input, target, moved) {
        Ok(()) => Ok(ConversationPin::Same),
        Err(error) => match error.downcast_ref::<ChoiceGone>() {
            Some(proof) => Ok(ConversationPin::Changed(*proof)),
            None => Err(error),
        },
    }
}

/// An error that is not a [`ChoiceGone`] says nothing of the choice.
fn still_chosen_on(
    conn: &Connection,
    human: i64,
    instruction: &str,
    input: &ConversationInput,
    target: SessionKey,
    moved: &dyn Fn(SessionKey) -> Result<bool>,
) -> Result<()> {
    let (session, native) =
        super::presentation::entry_on(conn, human, input.entry).map_err(|error| {
            match error.downcast_ref::<rusqlite::Error>() {
                Some(rusqlite::Error::QueryReturnedNoRows) => ChoiceGone::Owner.into(),
                _ => error,
            }
        })?;
    if input.retired || session != input.session || native != input.native {
        return Err(ChoiceGone::Entry.into());
    }
    if super::stopping::admission_epoch_on(conn, input.entry)? != input.epoch {
        return Err(ChoiceGone::Epoch.into());
    }
    let reference = input.reply.as_ref().context("No conversation was chosen")?;
    let (expected, focus, _) =
        selected_destination_on(conn, human, input.entry, &reference.source, moved)?;
    if *reference != expected {
        return Err(ChoiceGone::Destination.into());
    }
    anyhow::ensure!(
        focus.target == target
            && input.routing.as_ref().is_some_and(|r| {
                r.instruction.as_deref() == Some(instruction) && r.target == target
            }),
        "The message is not routed to the conversation that was chosen"
    );
    Ok(())
}

/// The messages that wait here, oldest first: whose each is, and its document.
fn waiting_choices_on(
    conn: &Connection,
    human: Option<i64>,
) -> Result<Vec<(String, i64, Option<String>)>> {
    let mut q = conn.prepare(
        "SELECT substr(b.key,14),CAST(b.value AS INTEGER),i.doc FROM bot_state b
         LEFT JOIN interaction_instructions i ON i.id=substr(b.key,14)
         WHERE b.key>='choice_waits:' AND b.key<'choice_waits;'
           AND (?1 IS NULL OR CAST(b.value AS INTEGER)=?1) ORDER BY b.rowid",
    )?;
    let rows = q.query_map([human], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The input of an instruction, where its person chose the destination.
fn pinned_input_on(
    conn: &Connection,
    human: i64,
    instruction: &str,
) -> Result<Option<ConversationInput>> {
    let id: Option<String> = conn.query_row(
        "SELECT source.event_id FROM interaction_instructions i JOIN interaction_sources source ON source.id=i.input_id WHERE i.id=?1 AND source.human_id=?2 AND source.channel='conversation'",
        params![instruction, human], |r| r.get(0)).optional()?;
    let Some(id) = id else { return Ok(None) };
    let input = super::conversation_inputs::read_on(conn, &id, human)?;
    let pinned = |r: &ConversationReply| r.source.starts_with("session:");
    Ok(input.reply.as_ref().is_some_and(pinned).then_some(input))
}

impl Store {
    /// Exact retained pin provenance, including current owner and generation.
    pub fn conversation_pinned_instruction(&self, human: i64, instruction: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let source:Option<(String,String)>=conn.query_row(
            "SELECT source.event_id,i.doc FROM interaction_instructions i JOIN interaction_sources source ON source.id=i.input_id WHERE i.id=?1 AND source.human_id=?2 AND source.channel='conversation'",
            params![instruction,human],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let Some((id, raw)) = source else {
            return Ok(false);
        };
        let input = super::conversation_inputs::read_on(&conn, &id, human)?;
        super::conversation_inputs::eligible_on(&conn, &input)?;
        let Some(reference) = input
            .reply
            .as_ref()
            .filter(|r| r.source.starts_with("session:"))
        else {
            return Ok(false);
        };
        let (expected, focus, _) =
            selected_destination_on(&conn, human, input.entry, &reference.source, &|k| {
                Ok(self.moved(k))
            })?;
        let selected: crate::interaction::Instruction = serde_json::from_str(&raw)?;
        Ok(*reference == expected
            && selected.target == focus.target
            && input.routing.as_ref().is_some_and(|r| {
                r.instruction.as_deref() == Some(instruction) && r.target == focus.target
            }))
    }

    /// Revalidate a retained session pin at every native admission boundary.
    /// Ordinary routes keep their existing admission contract.
    pub fn conversation_pin_dispatch_allowed(&self, human: i64, instruction: &str) -> Result<bool> {
        let pinned = {
            let conn = self.conn.lock().expect("store mutex poisoned");
            pinned_input_on(&conn, human, instruction)?
        };
        if pinned.is_none() {
            return Ok(true);
        }
        // Missing or retired pin authority is a refusal, never an ordinary route.
        Ok(self
            .conversation_pinned_instruction(human, instruction)
            .unwrap_or(false))
    }

    /// Whether this engine can hand over a message for a conversation that its
    /// person chose: this path is the one that delivers it, and its files are
    /// here. It says nothing of the choice, and the new core does not ask it: it
    /// gets the message, which names the files that are missing.
    pub(crate) fn conversation_choice_deliverable(
        &self,
        human: i64,
        instruction: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let Some(input) = pinned_input_on(&conn, human, instruction)? else {
            return Ok(());
        };
        super::conversation_inputs::deliverable_on(&conn, &input)?;
        super::conversation_inputs::validate_source_attachments(&conn, &input)
    }

    fn may_be_moved(&self, key: SessionKey) -> Result<bool> {
        self.engine_flag.get().map_or(Ok(false), |f| f.foreign(key))
    }

    /// Decides, once, what is done with a message for a conversation that its
    /// person chose, before it moves anything or is handed to whoever has it.
    /// The decision and what it does here are one act, so that nothing begins to
    /// hold it in between, and the person who withdraws it finds it either
    /// waiting or gone. `given`: whether the journal already has it.
    pub(crate) fn conversation_choice_decide(
        &self,
        human: i64,
        instruction: &str,
        target: SessionKey,
        given: &dyn Fn() -> Result<bool>,
    ) -> Result<ChoiceDecision> {
        let decided = self.choice_decided(human, instruction, target, given);
        let Err(unread) = decided else { return decided };
        if given()? {
            return Ok(ChoiceDecision::Goes { same: false });
        }
        self.conversation_choice_waits(instruction, human)?;
        Ok(ChoiceDecision::Waits(Some(unread)))
    }

    fn choice_decided(
        &self,
        human: i64,
        instruction: &str,
        target: SessionKey,
        given: &dyn Fn() -> Result<bool>,
    ) -> Result<ChoiceDecision> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(input) = pinned_input_on(&tx, human, instruction)? else {
            return Ok(ChoiceDecision::Goes { same: true });
        };
        let queued: bool = tx.query_row(
            "SELECT phase='queued' FROM interaction_instructions WHERE id=?1",
            [instruction],
            |r| r.get(0),
        )?;
        if !queued {
            return Ok(ChoiceDecision::Settled(None));
        }
        let moved = |k| self.may_be_moved(k);
        let pin = choice_on(&tx, human, instruction, &input, target, &moved)?;
        let mark = format!("{CHOICE_WAITS}{instruction}");
        let decision = match pin {
            ConversationPin::Same => ChoiceDecision::Goes { same: true },
            _ if given()? => ChoiceDecision::Goes { same: false },
            ConversationPin::Held => ChoiceDecision::Waits(None),
            ConversationPin::Changed(proof) => {
                super::interaction::cancel_unsent_on(&tx, instruction, human)?;
                ChoiceDecision::Settled(Some(proof))
            }
        };
        if matches!(decision, ChoiceDecision::Waits(_)) {
            tx.execute(
                "INSERT OR REPLACE INTO bot_state(key,value) VALUES(?1,?2)",
                params![mark, human.to_string()],
            )?;
        } else {
            tx.execute("DELETE FROM bot_state WHERE key=?1", [mark])?;
        }
        tx.commit()?;
        Ok(decision)
    }

    /// This message waits until it can be decided where it goes (see
    /// [`Self::conversation_choice_decide`]), also after a restart.
    pub(crate) fn conversation_choice_waits(&self, instruction: &str, human: i64) -> Result<()> {
        self.save_bot_state(&format!("{CHOICE_WAITS}{instruction}"), &human.to_string())
    }

    /// Those that wait and need not any more. Each keeps its mark until it is
    /// decided again. Where `nobody` answers there is nothing to wait for.
    pub(crate) fn conversation_choices_freed(
        &self,
        nobody: &dyn Fn(SessionKey) -> Result<bool>,
    ) -> Result<Vec<(String, i64)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut freed = vec![];
        for (id, human, _) in waiting_choices_on(&conn, None)? {
            let one: Option<(String, String)> = conn
                .query_row(
                    "SELECT phase,doc FROM interaction_instructions WHERE id=?1",
                    [&id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((_, doc)) = one.filter(|(phase, _)| phase == "queued") else {
                conn.execute(
                    "DELETE FROM bot_state WHERE key=?1",
                    [format!("{CHOICE_WAITS}{id}")],
                )?;
                continue;
            };
            let free = || -> Result<bool> {
                let target = serde_json::from_str::<crate::interaction::Instruction>(&doc)?.target;
                let Some(input) = pinned_input_on(&conn, human, &id)? else {
                    return Ok(true);
                };
                let moved = |k| self.may_be_moved(k);
                let pin = choice_on(&conn, human, &id, &input, target, &moved)?;
                Ok(pin != ConversationPin::Held || nobody(target)?)
            };
            if free().unwrap_or(false) {
                freed.push((id, human));
            }
        }
        Ok(freed)
    }

    /// The person withdraws what still waits here to go to `only`, or to
    /// whichever they chose: their words, of each that goes nowhere now.
    pub(crate) fn conversation_choices_withdrawn(
        &self,
        human: i64,
        only: Option<SessionKey>,
    ) -> Result<Vec<String>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut withdrawn = vec![];
        for (id, _, doc) in waiting_choices_on(&tx, Some(human))? {
            let Some(doc) = doc else { continue };
            let one: crate::interaction::Instruction = serde_json::from_str(&doc)?;
            if only.is_some_and(|only| only != one.target) {
                continue;
            }
            if super::interaction::cancel_unsent_on(&tx, &id, human)? {
                withdrawn.push(one.text);
            }
            tx.execute(
                "DELETE FROM bot_state WHERE key=?1",
                [format!("{CHOICE_WAITS}{id}")],
            )?;
        }
        tx.commit()?;
        Ok(withdrawn)
    }

    /// The conversation of a session that the app's page has selected, only to
    /// name it: whether it can take a message is not looked at. `None`: the
    /// selection names none that is theirs, which is not the same as no selection.
    pub(crate) fn conversation_selected_key(
        &self,
        human: i64,
        reply: &ConversationReply,
    ) -> Result<Option<SessionKey>> {
        let Some(source) = reply.source.strip_prefix("session:") else {
            return Ok(None);
        };
        let (session, _) = session_parts(source)?;
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                "SELECT chat_id,thread_id FROM sessions WHERE id=?1 AND creator_user_id=?2",
                params![session, human],
                |r| Ok(SessionKey::new(r.get(0)?, Some(r.get(1)?))),
            )
            .optional()?)
    }

    /// Whether that conversation still is that session, and the person's.
    pub(crate) fn conversation_session_owned(
        &self,
        human: i64,
        key: SessionKey,
        session: i64,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
             WHERE s.id=?1 AND s.chat_id=?2 AND s.thread_id=?3 AND s.creator_user_id=?4 AND u.allowed=1)",
            params![session, key.chat_id, key.thread_id, human],
            |r| r.get(0),
        )?)
    }

    /// Current owned targets for an explicit UI pin, not router enrollment.
    pub(crate) fn conversation_command_topic(
        &self,
        human: i64,
        entry: SessionKey,
        reply: Option<&ConversationReply>,
    ) -> Result<SessionKey> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let Some(reply) = reply else { return Ok(entry) };
        if reply.context_only || !reply.source.starts_with("session:") {
            bail!("Select an owned topic");
        }
        Ok(reply_on(&conn, human, entry, reply, &|k| Ok(self.moved(k)))?.target)
    }

    pub fn conversation_workspace_destinations(
        &self,
        human: i64,
        entry: SessionKey,
    ) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, native) = super::presentation::entry_on(&conn, human, entry)?;
        let binding = super::presentation::entry_binding(&conn, human, entry, session)?;
        let mut q = conn.prepare("SELECT s.id,s.model,s.reasoning_effort FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id WHERE s.creator_user_id=?1 AND u.allowed=1 ORDER BY s.id")?;
        let ids = q
            .query_map([human], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut items = Vec::new();
        let mut entry_runtime = Value::Null;
        for (id, model, effort) in ids {
            let runtime = json!({"harness":"codex","model":model,"effort":effort});
            if id == session {
                entry_runtime = runtime.clone();
            }
            let Ok((reference, focus, label)) =
                destination_on(&conn, human, entry, id, &|k| Ok(self.moved(k)))
            else {
                continue;
            };
            let latest: Option<i64>=conn.query_row(
                "SELECT m.rowid FROM interaction_native_messages m JOIN turns t ON t.id=m.local_turn WHERE t.session_id=?1 AND t.execution_harness='codex' AND m.native_thread=?2 AND COALESCE(m.phase,'final_answer') IN ('commentary','final_answer','final') ORDER BY m.rowid DESC LIMIT 1",
                params![id,focus.native],|r|r.get(0)).optional()?;
            let result_available: bool=conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM interaction_native_messages m JOIN turns t ON t.id=m.local_turn WHERE t.session_id=?1 AND t.execution_harness='codex' AND m.native_thread=?2 AND COALESCE(m.phase,'final_answer') IN ('final_answer','final'))",
                params![id,focus.native],|r|r.get(0))?;
            let latest_reply = latest
                .map(|row| {
                    selected_destination_on(
                        &conn,
                        human,
                        entry,
                        &format!("session:{id}/{row}"),
                        &|k| Ok(self.moved(k)),
                    )
                    .map(|v| v.0)
                })
                .transpose()?;
            items.push(
                json!({"audio_key":format!("{}:{}",focus.target.chat_id,focus.target.thread_id),
                "label":label,"runtime":runtime,"destination":reference,"latest_reply":latest_reply,"result_available":result_available}),
            );
        }
        let entry_latest: Option<i64>=conn.query_row(
            "SELECT m.rowid FROM interaction_native_messages m JOIN turns t ON t.id=m.local_turn WHERE t.session_id=?1 AND t.execution_harness='codex' AND m.native_thread=?2 ORDER BY m.rowid DESC LIMIT 1",
            params![session,native],|r|r.get(0)).optional()?;
        let entry_latest_reply=entry_latest.map(|row|super::presentation::source_on(&conn,human,entry,&format!("native:{row}")))
            .transpose()?.flatten().map(|source|json!({"source":source["id"],"revision":source["revision"],"context_only":true}));
        Ok(
            json!({"schema":"daimon.session-destinations/v1","binding":binding,"entry_binding":[human,entry,session,native],"items":items,"entry_runtime":entry_runtime,"entry_latest_reply":entry_latest_reply,
            "meaning":"Owned current destination references. Listing does not admit input, enroll routing or start work."}),
        )
    }
    /// Only current originals expose their exact retained, definitely-unsent routes.
    pub fn conversation_recoverable_routes(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
    ) -> Result<Vec<crate::interaction::Instruction>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let input = super::conversation_inputs::read_on(&conn, id, human)?;
        if input.entry != entry || super::conversation_inputs::eligible_on(&conn, &input).is_err() {
            return Ok(vec![]);
        }
        let mut stmt = conn.prepare("SELECT i.doc FROM interaction_instructions i JOIN interaction_sources source ON source.id=i.input_id JOIN sessions target ON target.id=i.session_id JOIN users u ON u.tg_user_id=target.creator_user_id WHERE source.channel='conversation' AND source.event_id=?1 AND source.human_id=?2 AND target.creator_user_id=?2 AND u.allowed=1 AND i.phase='retained_unsent' ORDER BY i.rowid")?;
        let rows = stmt
            .query_map(params![id, human], |r| r.get::<_, String>(0))?
            .map(|r| {
                Ok(serde_json::from_str::<crate::interaction::Instruction>(
                    &r?,
                )?)
            })
            .collect::<Result<Vec<_>>>()?;
        let mut available = vec![];
        for route in rows {
            if !super::stopping::fenced_on(&conn, route.target)?
                && !super::maintenance_writer_held_on(&conn, route.target)?
                && super::interaction::target_execution_allowed_on(&conn, &route)?
            {
                available.push(route);
            }
        }
        Ok(available)
    }

    /// Explicit authenticated recovery uses the same original/instruction identity.
    /// The current entry and selected source are checked in the transition transaction.
    pub fn conversation_recover_route(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
        instruction: &str,
        paired: bool,
    ) -> Result<(bool, SessionKey)> {
        // Git verification must not hold the owner writer. The same
        // checkpoint and authority are checked again in the requeue transaction.
        let startup = if paired {
            self.interaction_instruction(instruction, human)?
                .filter(|selected| selected.codex_recovery_refusal.is_some())
                .map(|selected| self.project_startup(selected.target, entry, human))
        } else {
            None
        };
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let input = super::conversation_inputs::read_on(&tx, id, human)?;
        if input.entry != entry {
            bail!("Recovery belongs to another entry");
        }
        super::conversation_inputs::eligible_on(&tx, &input)?;
        let (raw, phase): (String, String)=tx.query_row("SELECT i.doc,i.phase FROM interaction_instructions i JOIN interaction_sources source ON source.id=i.input_id WHERE i.id=?1 AND source.channel='conversation' AND source.event_id=?2 AND source.human_id=?3",params![instruction,id,human],|r|Ok((r.get(0)?,r.get(1)?))).context("Recovery does not match this original route")?;
        let mut selected: crate::interaction::Instruction = serde_json::from_str(&raw)?;
        selected.phase = phase.as_str().try_into()?;
        if super::stopping::fenced_on(&tx, selected.target)?
            || super::maintenance_writer_held_on(&tx, selected.target)?
        {
            bail!("Selected work session is held");
        }
        if selected
            .codex_successor_reservation
            .as_ref()
            .is_some_and(|r| r.creation_turn.is_some())
        {
            return Ok((false, selected.target));
        }
        let reservation = startup
            .as_ref()
            .map(|startup| startup.successor_reservation_on(&tx, entry, &selected))
            .transpose()?
            .flatten();
        let changed = super::interaction::recover_on(
            &tx,
            instruction,
            human,
            &self.instance_id,
            paired,
            None,
        )?;
        if changed && let Some(reservation) = reservation {
            tx.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.codex_successor_reservation',json(?2))
                 WHERE id=?1 AND phase='queued'",
                params![instruction, serde_json::to_string(&reservation)?],
            )?;
            if selected.codex_successor_reservation.as_ref() != Some(&reservation) {
                tx.execute(
                    "INSERT INTO audit_log(actor_user_id,action,details_json,created_at)
                     VALUES(?1,'codex_project_successor_reserved',?2,?3)",
                    params![
                        human,
                        json!({
                            "original": id, "instruction": instruction, "reservation": reservation
                        })
                        .to_string(),
                        now_string()
                    ],
                )?;
            }
        }
        if changed {
            tx.execute("INSERT INTO audit_log(actor_user_id,action,details_json,created_at) VALUES(?1,'conversation_route_recovery',?2,?3)",params![human,json!({"original":id,"instruction":instruction,"entry":entry,"target":selected.target,"kind":"explicit_known_unsent_recovery"}).to_string(),now_string()])?;
        }
        tx.commit()?;
        Ok((changed, selected.target))
    }

    pub fn conversation_continuation(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
    ) -> Result<Option<ConversationReply>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let input = super::conversation_inputs::read_on(&conn, id, human)?;
        continuation_on(&conn, human, entry, &input)
    }
    /// The session a reply selects, for a control typed with it: resolved
    /// before its owner is (SabioAstra r4 #1797-1). None: the reply is
    /// context only, or selects nothing this human owns.
    pub fn conversation_reply_target(
        &self,
        human: i64,
        entry: SessionKey,
        reply: &ConversationReply,
    ) -> Result<Option<SessionKey>> {
        if reply.context_only {
            return Ok(None);
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(reply_on(&conn, human, entry, reply, &|k| Ok(self.moved(k)))
            .ok()
            .map(|f| f.target))
    }
    pub fn conversation_route(
        &self,
        human: i64,
        id: &str,
        profile: &crate::interaction::InteractionConfig,
        resolve: Option<&str>,
    ) -> Result<Option<ConversationRouteAction>> {
        self.conversation_route_selected(human, id, profile, resolve, None)
    }
    pub fn conversation_route_clarified(
        &self,
        human: i64,
        id: &str,
        profile: &crate::interaction::InteractionConfig,
        selector: &str,
        clarification: (
            &str,
            &crate::interaction::InputReference,
            &tokio_util::sync::CancellationToken,
        ),
    ) -> Result<Option<ConversationRouteAction>> {
        self.conversation_route_selected(human, id, profile, Some(selector), Some(clarification))
    }
    fn conversation_route_selected(
        &self,
        human: i64,
        id: &str,
        profile: &crate::interaction::InteractionConfig,
        resolve: Option<&str>,
        clarification: Option<(
            &str,
            &crate::interaction::InputReference,
            &tokio_util::sync::CancellationToken,
        )>,
    ) -> Result<Option<ConversationRouteAction>> {
        use crate::interaction::{RequestRelation, ReturnRoute, SourceInput};
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        if clarification.is_some_and(|(_, _, closed)| closed.is_cancelled()) {
            bail!("Clarification request closed before admission");
        }
        let mut input = super::conversation_inputs::read_on(&tx, id, human)?;
        super::conversation_inputs::eligible_on(&tx, &input)?;
        if input.entry != profile.entry() || profile.human_id != human {
            bail!("Routing profile mismatch");
        }
        let selection_input = if let Some((native, reference, _)) = clarification {
            // Resolve from a later actual human utterance, never model-authored
            // replacement text or an earlier statement reused as fresh consent.
            if input.native != native {
                bail!("Pending input belongs to another entry generation");
            }
            let (source, _) = super::dialogue::original_on(
                &tx,
                input.entry,
                human,
                native,
                reference,
                "",
                false,
            )?;
            let selected_order = super::dialogue::original_order_on(&tx, &source)?
                .context("Clarification capture order unavailable")?;
            let pending_order:i64 = tx.query_row("SELECT id FROM original_ingress_order WHERE channel='conversation' AND event_id=?1",[&input.id],|r|r.get(0))?;
            if selected_order <= pending_order {
                bail!("Clarification must follow the pending input");
            }
            Some(reference.clone())
        } else {
            None
        };
        if matches!(input.phase.as_str(), "routed" | "interruption") {
            if selection_input.is_some()
                && input
                    .routing
                    .as_ref()
                    .and_then(|r| r.selection_input.as_ref())
                    != selection_input.as_ref()
            {
                bail!("A retained clarification cannot change");
            }
            if let Some(selector) = resolve {
                let selected = profile.resolve(selector.strip_prefix('#').unwrap_or(selector));
                if selected.len() != 1
                    || input.routing.as_ref().map(|r| r.target) != Some(selected[0])
                {
                    bail!("A retained destination cannot change");
                }
            }
            return Ok(None);
        }
        if (resolve.is_some() && input.phase != "awaiting_target")
            || (resolve.is_none() && input.phase != "retained")
        {
            bail!("Input no longer accepts routing selection");
        }
        let explicit = crate::interaction::explicit_selector(&input.text);
        let (targets, body) = if input
            .reply
            .as_ref()
            .is_some_and(|r| r.source.starts_with("session:"))
        {
            let focus = input.focus.as_ref().context("Pinned destination missing")?;
            (vec![focus.target], input.text.as_str())
        } else if let Some(selector) = resolve {
            (
                profile.resolve(selector.strip_prefix('#').unwrap_or(selector)),
                explicit.map_or(input.text.as_str(), |(_, body)| body),
            )
        } else if let Some((selector, body)) = explicit {
            (profile.resolve(selector), body)
        } else if let Some(focus) = input
            .focus
            .as_ref()
            .filter(|_| !input.reply.as_ref().is_some_and(|r| r.context_only))
        {
            (vec![focus.target], input.text.as_str())
        } else {
            return Ok(None);
        };
        if targets.len() != 1 {
            if clarification.is_some() {
                bail!("Select one unambiguous enrolled clarification destination");
            }
            input.phase = "awaiting_target".into();
            save_on(&tx, &input)?;
            if clarification.is_some_and(|(_, _, closed)| closed.is_cancelled()) {
                bail!("Clarification request closed before commit");
            }
            tx.commit()?;
            return Ok(None);
        }
        let target = targets[0];
        let pinned = input
            .reply
            .as_ref()
            .filter(|r| r.source.starts_with("session:"));
        if profile.target(target.thread_id) != Some(target)
            && !(pinned.is_some() && input.focus.as_ref().is_some_and(|f| f.target == target))
        {
            bail!("Target is not enrolled or explicitly pinned");
        }
        let label = if let Some(reference) = pinned {
            let (expected, focus, label) =
                selected_destination_on(&tx, human, input.entry, &reference.source, &|k| {
                    Ok(self.moved(k))
                })?;
            if *reference != expected {
                bail!("Pinned session changed during input preparation");
            }
            if focus.target == target {
                label
            } else {
                profile
                    .targets
                    .iter()
                    .find(|t| t.topic_id == target.thread_id)
                    .context("Missing target label")?
                    .name
                    .clone()
            }
        } else {
            profile
                .targets
                .iter()
                .find(|t| t.topic_id == target.thread_id)
                .context("Missing target label")?
                .name
                .clone()
        };
        let route = profile
            .portable_route(target)
            .map(|(engine, config)| (engine, &config.transport.source, config.agy_cli));
        if pinned.is_some()
            && input
                .focus
                .as_ref()
                .is_some_and(|focus| focus.native.is_none())
            && route.is_none()
            && !super::creation::empty_topic_profile_on(&tx, target, human)?
                .is_some_and(|selected| selected.harness == crate::execution::Harness::Codex)
            // The new core's needs no route of this engine.
            && !self.moved(target)
        {
            bail!("Selected portable route is no longer available");
        }
        let permits_file_only = !input.files.is_empty()
            && route.is_some_and(|(engine, _, agy)| {
                agy || engine == crate::interaction::ForegroundEngine::Claude
            });
        if body.trim().is_empty() && !permits_file_only {
            bail!("Write a message after the selector");
        }
        // What comes with something attached is content, as `daimon_engine_flag::control` reads
        // it, and so is a recording that had waited when it came in (#1788).
        let order = match &input.voice {
            Some(voice) => voice.late != Some(true),
            None => input.files.is_empty() && input.visual.is_none(),
        };
        let interrupt = order
            && crate::telegram::normalize_command(body, None)
                .is_some_and(|(name, args)| name == "/interrupt" && args.is_empty());
        // Not taken here also as content: a harness reads its own commands in it.
        if daimon_engine_flag::for_a_harness(body)
            && !interrupt
            && !(route.is_some_and(|(engine, _, _)| {
                engine == crate::interaction::ForegroundEngine::Claude
            }) && input.selected_claude_goal())
        {
            bail!("Only scoped /interrupt or a directly selected Claude /goal is supported");
        }
        let target_session:i64=tx.query_row("SELECT s.id FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1",params![target.chat_id,target.thread_id,human],|r|r.get(0))?;
        let selected_focus = input.focus.as_ref().filter(|f| {
            f.target == target && !input.reply.as_ref().is_some_and(|r| r.context_only)
        });
        if let Some(focus) = selected_focus {
            let (native, fresh): (Option<String>, bool) = tx.query_row(
                "SELECT codex_thread_id,force_fresh_thread FROM sessions WHERE id=?1",
                [target_session],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if focus.retired
                || focus.session != target_session
                || (fresh && focus.native.is_some())
                || focus
                    .native
                    .as_ref()
                    .is_some_and(|n| Some(n) != native.as_ref())
            {
                bail!("Selected work session changed during input preparation");
            }
        }
        let inherited = selected_focus.filter(|f| !f.requests.is_empty());
        // A typed stop order for the selected topic is its scoped /interrupt.
        // Its beginning may name a conversation also where one was chosen: what it
        // is, is of what comes after that.
        let typed = daimon_engine_flag::Typed::read(&input.text, order);
        if interrupt || typed.control == Some("stop") {
            input.phase = "interruption".into();
            input.routing = Some(ConversationRouting {
                subscription_limit: None,
                context_unavailable: false,
                goal_control_unavailable: false,
                native_tool_declined: false,
                target,
                label,
                session: target_session,
                selection: if selection_input.is_some() {
                    "integrator_clarification"
                } else if resolve.is_some() {
                    "human_clarification"
                } else if explicit.is_some() {
                    "explicit_selector"
                } else {
                    "reply"
                }
                .into(),
                selection_input,
                instruction: None,
                phase: "unconfirmed".into(),
            });
            save_on(&tx, &input)?;
            if clarification.is_some_and(|(_, _, closed)| closed.is_cancelled()) {
                bail!("Clarification request closed before commit");
            }
            tx.commit()?;
            return Ok(Some(ConversationRouteAction::Interrupt(target)));
        }
        let source = SourceInput {
            telegram_files: vec![],
            telegram_album_members: Vec::new(),
            tribu_source: input.tribu_source.clone(),
            transcription: input.voice.as_ref().and_then(|v| v.transcription.clone()),
            channel: "conversation".into(),
            event_id: input.id.clone(),
            update_id: None,
            human_id: human,
            target_sessions: vec![target_session],
            origin: ReturnRoute {
                chat_id: input.entry.chat_id,
                thread_id: input.entry.thread_id,
                message_id: None,
            },
            text: input.text.clone(),
        };
        let relation = inherited
            .map(|f| RequestRelation::Amends(f.requests.clone()))
            .unwrap_or(RequestRelation::New);
        let (instruction, fresh) = super::interaction::admit_selected_on(
            &tx,
            &source,
            target,
            relation,
            &self.instance_id,
            None,
            route,
        )?;
        input.phase = "routed".into();
        input.routing = Some(ConversationRouting {
            subscription_limit: None,
            context_unavailable: false,
            goal_control_unavailable: false,
            native_tool_declined: false,
            target,
            label,
            session: target_session,
            selection: if selection_input.is_some() {
                "integrator_clarification"
            } else if resolve.is_some() {
                "human_clarification"
            } else if explicit.is_some() {
                "explicit_selector"
            } else if pinned.is_some() {
                "session_destination"
            } else {
                "reply"
            }
            .into(),
            selection_input,
            instruction: Some(instruction.id.clone()),
            phase: instruction.phase.as_str().into(),
        });
        save_on(&tx, &input)?;
        if clarification.is_some_and(|(_, _, closed)| closed.is_cancelled()) {
            bail!("Clarification request closed before commit");
        }
        tx.commit()?;
        Ok(Some(ConversationRouteAction::Worker(
            Box::new(instruction),
            fresh,
        )))
    }
    pub fn conversation_pending_routes(
        &self,
        human: i64,
        entry: SessionKey,
        native: &str,
    ) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (_, current) = super::presentation::entry_on(&conn, human, entry)?;
        if current != native {
            bail!("Entry native generation changed");
        }
        let epoch = super::stopping::admission_epoch_on(&conn, entry)?;
        let mut query=conn.prepare("SELECT id FROM conversation_inputs WHERE human_id=?1 AND session_id=(SELECT id FROM sessions WHERE chat_id=?2 AND thread_id=?3) AND native_thread=?4 AND phase='awaiting_target' AND retired=0 AND json_extract(doc,'$.epoch')=?5 ORDER BY created_at DESC,id LIMIT 13")?;
        let ids = query
            .query_map(
                params![human, entry.chat_id, entry.thread_id, native, epoch],
                |r| r.get::<_, String>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let more = ids.len() > 12;
        let mut items = Vec::new();
        for id in ids.into_iter().take(12) {
            let input = super::conversation_inputs::read_on(&conn, &id, human)?;
            super::conversation_inputs::eligible_on(&conn, &input)?;
            items.push(json!({"id":input.id,"text_excerpt":input.text.chars().take(2000).collect::<String>(),"excerpt_bounded":true,"voice":input.voice,"phase":input.phase}));
        }
        Ok(
            json!({"kind":"pending_route_selections","items":items,"more":more,"authority":"Retained original inputs awaiting a destination, not permission to choose without a later human clarification"}),
        )
    }
    pub fn conversation_interruption_apply(
        &self,
        human: i64,
        id: &str,
        apply: impl FnOnce(&Connection, SessionKey) -> Option<bool>,
    ) -> Result<Option<bool>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let mut input = super::conversation_inputs::read_on(&tx, id, human)?;
        super::conversation_inputs::eligible_on(&tx, &input)?;
        if input.phase != "interruption" {
            bail!("Not a retained scoped interruption");
        }
        let route = input
            .routing
            .as_mut()
            .context("Missing interruption target")?;
        if route.instruction.is_some() || route.phase != "unconfirmed" {
            bail!("Interruption already settled");
        }
        let owned:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id WHERE s.id=?1 AND s.chat_id=?2 AND s.thread_id=?3 AND s.creator_user_id=?4 AND u.allowed=1)",params![route.session,route.target.chat_id,route.target.thread_id,human],|r|r.get(0))?;
        if !owned {
            bail!("Interruption target ownership changed");
        }
        // No await or native lookup is allowed between authority and token use.
        // A failed commit leaves the retained outcome unconfirmed, never replayable.
        let requested = apply(&tx, route.target);
        route.phase = match requested {
            Some(true) => "requested",
            Some(false) => "no_active_turn",
            None => "scope_unavailable",
        }
        .into();
        save_on(&tx, &input)?;
        tx.commit()?;
        Ok(requested)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interaction::{InputReference, InteractionConfig, RequestRelation};
    #[test]
    fn workspace_pin_routes_exact_original_without_integrating_turn_or_router_enrollment() {
        let (_file, store, mut profile, binding) = setup();
        profile.targets.clear();
        let destinations = store
            .conversation_workspace_destinations(100, profile.entry())
            .unwrap();
        let source = destinations["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["audio_key"] == "100:7")
            .unwrap();
        let reference: ConversationReply =
            serde_json::from_value(source["destination"].clone()).unwrap();
        let id = capture(
            &store,
            &profile,
            &binding,
            "#Other Keep these exact human words",
            Some(reference),
        );
        let instruction = worker(store.conversation_route(100, &id, &profile, None).unwrap());
        assert_eq!(instruction.target, SessionKey::new(100, Some(7)));
        let original = store
            .conversation_input_read(100, profile.entry(), &id)
            .unwrap();
        assert_eq!(original.text, "#Other Keep these exact human words");
        assert_eq!(original.phase, "routed");
        assert_eq!(original.local_turn, None);
        assert!(
            store
                .conversation_pinned_instruction(100, &instruction.id)
                .unwrap()
        );
        assert!(
            store
                .conversation_route(100, &id, &profile, None)
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .conversation_pin_dispatch_allowed(100, &instruction.id)
                .unwrap()
        );
        {
            let conn = store.conn.lock().unwrap();
            conn.execute("UPDATE sessions SET codex_thread_id='replacement' WHERE chat_id=100 AND thread_id=7", []).unwrap();
        }
        assert!(
            !store
                .conversation_pin_dispatch_allowed(100, &instruction.id)
                .unwrap()
        );
        let conn = store.conn.lock().unwrap();
        assert_eq!(
            conn.query_row("SELECT count(*) FROM interaction_enrollments", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn a_session_born_on_the_new_core_is_a_destination_only_while_that_has_it() {
        use daimon_engine_flag::{ConversationKey, Engine, FlagStore};
        let (_file, store, profile, binding) = setup();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let destination = |key: SessionKey| -> Option<ConversationReply> {
            let all = store
                .conversation_workspace_destinations(100, profile.entry())
                .unwrap();
            let key = format!("{}:{}", key.chat_id, key.thread_id);
            let mut items = all["items"].as_array().unwrap().iter();
            items
                .find(|v| v["audio_key"] == key)
                .map(|v| serde_json::from_value(v["destination"].clone()).unwrap())
        };
        let (alpha, garden) = (SessionKey::new(100, Some(7)), SessionKey::new(100, Some(9)));
        let bare = SessionKey::new(100, Some(10));
        let defaults = super::super::tests::defaults();
        store.new_engine_anchor(garden, 100, &defaults).unwrap();
        store.ensure_session(bare, 100, &defaults).unwrap();
        let before = destination(alpha).unwrap();
        // With no flag, and with one that says nothing of it, it is not one.
        assert!(destination(garden).is_none());
        let flag =
            crate::engine_flag::EngineFlag::open(Some(&crate::engine_flag::EngineFlagConfig {
                store: path.clone(),
                topics: vec!["*".into()],
                cross_engine: false,
                doors: Default::default(),
                old_engine_off: false,
                global_stop: None,
                goes_on: Default::default(),
                new_topic_door: None,
            }))
            .unwrap();
        store.set_engine_flag(flag.into()).unwrap();
        assert!(destination(garden).is_none());

        let mut driver = FlagStore::open(&path).unwrap();
        for topic in [7, 9, 10] {
            driver
                .assign(
                    &ConversationKey::new(format!("100:{topic}")),
                    Engine::New,
                    1,
                )
                .unwrap();
        }
        let reference = destination(garden).unwrap();
        // One that never started here nor was born there takes no message.
        assert!(destination(bare).is_none());
        // One that had a destination keeps the same, whoever has it.
        assert_eq!(destination(alpha).unwrap(), before);
        let send = || {
            store.conversation_input_capture_reply(
                100,
                profile.entry(),
                &binding,
                &Uuid::now_v7().to_string(),
                "Water it",
                Some(reference.clone()),
            )
        };
        let (input, _) = send().unwrap();
        let instruction = worker(
            store
                .conversation_route(100, &input.id, &profile, None)
                .unwrap(),
        );
        assert_eq!(instruction.target, garden);
        assert!(
            store
                .conversation_pin_dispatch_allowed(100, &instruction.id)
                .unwrap()
        );

        // Another owner, or another generation: the reference is refused.
        let owner = |engine: &str| {
            rusqlite::Connection::open(&path)
                .unwrap()
                .execute(
                    "UPDATE owners SET engine=?1 WHERE conversation='100:9'",
                    [engine],
                )
                .unwrap();
        };
        owner("old");
        assert!(destination(garden).is_none() && send().is_err());
        assert!(
            !store
                .conversation_pin_dispatch_allowed(100, &instruction.id)
                .unwrap()
        );
        owner("new");
        assert!(send().is_ok());
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE conversation_entry_generations SET generation='another'
                 WHERE session_id=(SELECT id FROM sessions WHERE chat_id=100 AND thread_id=9)",
                [],
            )
            .unwrap();
        assert!(send().is_err());
        assert_ne!(destination(garden).unwrap(), reference);
    }

    #[test]
    fn workspace_latest_reply_is_exact_owner_bound_and_revalidated_at_dispatch() {
        let (_file, store, mut profile, binding) = setup();
        profile.targets.clear();
        let key = SessionKey::new(100, Some(7));
        let session = store.get_session(key).unwrap().unwrap();
        let local = store
            .record_turn_started(
                session.id,
                &TurnRequest {
                    session_key: key,
                    from_user_id: 100,
                    prompt: "Direct work".into(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap();
        store.record_turn_native_thread(local, "native-7").unwrap();
        store
            .record_native_message(
                local,
                "native-7",
                "physical",
                "first",
                Some("final_answer"),
                "First result",
            )
            .unwrap();
        let destinations = store
            .conversation_workspace_destinations(100, profile.entry())
            .unwrap();
        let selected = destinations["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["audio_key"] == "100:7")
            .unwrap();
        let reference: ConversationReply =
            serde_json::from_value(selected["latest_reply"].clone()).unwrap();
        assert!(reference.source.contains('/'));
        reference.validate_context().unwrap();
        store
            .record_native_message(
                local,
                "native-7",
                "physical",
                "later",
                Some("commentary"),
                "Later progress",
            )
            .unwrap();
        // A newer message does not silently retarget a previously clicked reply.
        let id = capture(
            &store,
            &profile,
            &binding,
            "About the first result",
            Some(reference.clone()),
        );
        let instruction = worker(store.conversation_route(100, &id, &profile, None).unwrap());
        assert_eq!(instruction.target, key);
        assert!(
            store
                .conversation_pin_dispatch_allowed(100, &instruction.id)
                .unwrap()
        );
        assert!(
            store
                .conversation_input_read(100, profile.entry(), &id)
                .unwrap()
                .local_turn
                .is_none()
        );
        let conn = store.conn.lock().unwrap();
        let (_, focus, _) =
            selected_destination_on(&conn, 100, profile.entry(), &reference.source, &|_| {
                Ok(false)
            })
            .unwrap();
        assert_eq!(focus.session, session.id);
        // The row suffix cannot select a different owned session's message.
        drop(conn);
        let other = store
            .get_session(SessionKey::new(100, Some(8)))
            .unwrap()
            .unwrap();
        let forged = ConversationReply {
            source: reference.source.replacen(
                &format!("session:{}/", session.id),
                &format!("session:{}/", other.id),
                1,
            ),
            ..reference.clone()
        };
        assert!(
            store
                .conversation_input_capture_reply(
                    100,
                    profile.entry(),
                    &binding,
                    &Uuid::now_v7().to_string(),
                    "Forged",
                    Some(forged)
                )
                .is_err()
        );
        let altered = ConversationReply {
            revision: "0".repeat(64),
            ..reference.clone()
        };
        assert!(
            store
                .conversation_input_capture_reply(
                    100,
                    profile.entry(),
                    &binding,
                    &Uuid::now_v7().to_string(),
                    "Altered reference",
                    Some(altered)
                )
                .is_err()
        );
        store
            .set_session_codex_thread(key, "replacement-native")
            .unwrap();
        assert!(
            !store
                .conversation_pin_dispatch_allowed(100, &instruction.id)
                .unwrap()
        );
        assert!(
            store
                .conversation_input_capture_reply(
                    100,
                    profile.entry(),
                    &binding,
                    &Uuid::now_v7().to_string(),
                    "Stale generation",
                    Some(reference)
                )
                .is_err()
        );
        for value in ["1/0", "1/01", "1/2/3", "1/", "0/1", "1/-2"] {
            assert!(session_parts(value).is_err());
        }
    }

    #[test]
    fn workspace_pin_refuses_stale_owner_generation_and_foreign_references() {
        let (_file, store, profile, binding) = setup();
        let destinations = store
            .conversation_workspace_destinations(100, profile.entry())
            .unwrap();
        let source = destinations["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["audio_key"] == "100:7")
            .unwrap();
        let reference: ConversationReply =
            serde_json::from_value(source["destination"].clone()).unwrap();
        let id = capture(
            &store,
            &profile,
            &binding,
            "Prepared before native replacement",
            Some(reference.clone()),
        );
        store
            .set_session_codex_thread(SessionKey::new(100, Some(7)), "replacement-native")
            .unwrap();
        assert!(store.conversation_route(100, &id, &profile, None).is_err());
        let new_id = Uuid::now_v7().to_string();
        assert!(
            store
                .conversation_input_capture_reply(
                    100,
                    profile.entry(),
                    &binding,
                    &new_id,
                    "Stale pin",
                    Some(reference)
                )
                .is_err()
        );
        assert!(
            store
                .conversation_workspace_destinations(101, profile.entry())
                .is_err()
        );
        let original = store
            .conversation_input_read(100, profile.entry(), &id)
            .unwrap();
        assert_eq!(original.phase, "retained");
        assert_eq!(original.local_turn, None);
    }

    #[test]
    fn integrator_message_reference_is_compact_context_without_a_worker_target() {
        let (_file, store, profile, binding) = setup();
        let reference = ConversationReply {
            source: "native:42".into(),
            revision: "a".repeat(64),
            context_only: true,
        };
        assert!(reference.validate_context().is_ok());
        let id = capture(
            &store,
            &profile,
            &binding,
            "About that earlier answer",
            Some(reference.clone()),
        );
        let original = store
            .conversation_input_read(100, profile.entry(), &id)
            .unwrap();
        assert_eq!(original.reply, Some(reference.clone()));
        assert!(original.focus.is_none());
        let rendered = original.rendered();
        assert!(rendered.contains("native:42"));
        assert!(rendered.contains("conversation_part"));
        assert_eq!(original.text, "About that earlier answer");
        for source in [
            "native:0",
            "native:01",
            "native:-1",
            "native:9223372036854775808",
        ] {
            assert!(
                ConversationReply {
                    source: source.into(),
                    ..reference.clone()
                }
                .validate_context()
                .is_err()
            );
        }
        assert!(
            ConversationReply {
                context_only: false,
                ..reference
            }
            .validate_context()
            .is_err()
        );
    }
    #[test]
    fn tribu_routing_preserves_authenticated_original_and_single_integrator() {
        let (_file, store, profile, _) = setup();
        let source = crate::interaction::TribuSource {
            record: json!({
                "schema":"dm.tribu-human-request/v1", "id":"a".repeat(64),
                "revision":"b".repeat(64), "being_ref":"fixture-being",
                "human":{"telegram_id":100}, "text":"#Alpha inspect the requested fixture",
                "attestation":{"kind":"authenticated-telegram-ingress"}
            }),
        };
        let (input, _) = store
            .conversation_tribu_capture(100, profile.entry(), source.clone(), 20)
            .unwrap();
        let action = store
            .conversation_route(100, &input.id, &profile, None)
            .unwrap()
            .unwrap();
        let ConversationRouteAction::Worker(instruction, _) = action else {
            panic!("expected existing worker route");
        };
        let routed = store.interaction_source(&instruction.id, 100).unwrap();
        assert_eq!(routed.tribu_source, Some(source));
        assert_eq!(routed.event_id, input.id);
        assert_eq!(routed.channel, "conversation");
        assert_eq!(routed.origin.thread_id, profile.topic_id);
        assert_eq!(
            store
                .get_session(profile.entry())
                .unwrap()
                .unwrap()
                .codex_thread_id
                .as_deref(),
            Some("native-1")
        );
    }

    fn setup() -> (tempfile::NamedTempFile, Store, InteractionConfig, String) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let profile:InteractionConfig=serde_json::from_value(json!({"human_id":100,"chat_id":100,"topic_id":1,"targets":[{"name":"Alpha","topic_id":7},{"name":"Beta","topic_id":8}]})).unwrap();
        for topic in [1, 7, 8] {
            let key = SessionKey::new(100, Some(topic));
            store.ensure_session(key, 100, &defaults).unwrap();
            store
                .set_session_codex_thread(key, &format!("native-{topic}"))
                .unwrap();
        }
        let binding = store
            .conversation_request_binding(100, profile.entry())
            .unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        (file, store, profile, binding)
    }
    fn capture(
        store: &Store,
        profile: &InteractionConfig,
        binding: &str,
        text: &str,
        reply: Option<ConversationReply>,
    ) -> String {
        let id = Uuid::now_v7().to_string();
        store
            .conversation_input_capture_reply(100, profile.entry(), binding, &id, text, reply)
            .unwrap();
        id
    }
    fn worker(action: Option<ConversationRouteAction>) -> crate::interaction::Instruction {
        match action.unwrap() {
            ConversationRouteAction::Worker(i, true) => *i,
            _ => panic!("Expected one new worker instruction"),
        }
    }
    #[test]
    fn closed_clarification_waiting_for_store_lock_cannot_admit() {
        let (_file, store, p, binding) = setup();
        let pending = capture(
            &store,
            &p,
            &binding,
            "#Unknown Preserve this original",
            None,
        );
        assert!(
            store
                .conversation_route(100, &pending, &p, None)
                .unwrap()
                .is_none()
        );
        let later = capture(
            &store,
            &p,
            &binding,
            "#Beta A later actual human input",
            None,
        );
        worker(store.conversation_route(100, &later, &p, None).unwrap());
        let reference = InputReference::Conversation(later);
        let store = std::sync::Arc::new(store);
        let closed = tokio_util::sync::CancellationToken::new();
        let guard = store.conn.lock().unwrap();
        let (send, ready) = std::sync::mpsc::channel();
        let task_store = store.clone();
        let task_profile = p.clone();
        let task_id = pending.clone();
        let task_closed = closed.clone();
        let task = std::thread::spawn(move || {
            send.send(()).unwrap();
            task_store
                .conversation_route_clarified(
                    100,
                    &task_id,
                    &task_profile,
                    "Alpha",
                    ("native-1", &reference, &task_closed),
                )
                .err()
                .unwrap()
                .to_string()
        });
        ready.recv().unwrap();
        closed.cancel();
        drop(guard);
        assert!(task.join().unwrap().contains("closed before admission"));
        assert_eq!(
            store
                .conversation_input_read(100, p.entry(), &pending)
                .unwrap()
                .phase,
            "awaiting_target"
        );
        assert_eq!(
            store
                .conn
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM interaction_instructions", [], |r| r
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            1
        );
    }
    #[test]
    fn old_admission_epoch_does_not_hide_current_pending_routes() {
        let (_file, store, p, binding) = setup();
        let old = capture(
            &store,
            &p,
            &binding,
            "#Unknown Earlier pending original",
            None,
        );
        store.conversation_route(100, &old, &p, None).unwrap();
        store.conn.lock().unwrap().execute("INSERT INTO bot_state(key,value) VALUES('stop_admission_epoch:100','synthetic-new-epoch')",[]).unwrap();
        let current = capture(
            &store,
            &p,
            &binding,
            "#Unknown Current pending original",
            None,
        );
        store.conversation_route(100, &current, &p, None).unwrap();
        let inventory = store
            .conversation_pending_routes(100, p.entry(), "native-1")
            .unwrap();
        assert_eq!(inventory["items"].as_array().unwrap().len(), 1);
        assert_eq!(inventory["items"][0]["id"], current);
        assert_eq!(
            store
                .conversation_input_read(100, p.entry(), &old)
                .unwrap()
                .phase,
            "awaiting_target"
        );
    }
    #[test]
    fn explicit_original_and_reply_reuse_requests_without_entry_model_or_retargeting() {
        let (_file, store, p, binding) = setup();
        let id = capture(&store, &p, &binding, "#Alpha Work on requirement13", None);
        let first = worker(store.conversation_route(100, &id, &p, None).unwrap());
        assert_eq!(first.target.thread_id, 7);
        let root = store.conversation_input_read(100, p.entry(), &id).unwrap();
        assert_eq!(root.phase, "routed");
        assert_eq!(root.local_turn, None);
        assert_eq!(
            store
                .conn
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM turns", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert!(
            store
                .interaction_entry_original(
                    p.entry(),
                    100,
                    "native-1",
                    &InputReference::Conversation(id.clone()),
                    ""
                )
                .is_ok()
        );
        assert!(
            store
                .interaction_entry_references(p.entry(), 100, "native-1")
                .unwrap()
                .contains(&InputReference::Conversation(id.clone()))
        );
        assert!(store.conversation_route(100, &id, &p, Some("t8")).is_err());
        assert!(
            store
                .conversation_route(100, &id, &p, Some("t7"))
                .unwrap()
                .is_none()
        );
        let reply = store
            .conversation_continuation(100, p.entry(), &id)
            .unwrap()
            .unwrap();
        let amended = capture(
            &store,
            &p,
            &binding,
            "Use requirement17 instead",
            Some(reply.clone()),
        );
        let second = worker(store.conversation_route(100, &amended, &p, None).unwrap());
        assert_eq!(
            second.relation,
            RequestRelation::Amends(first.requests.clone())
        );
        let explicit = capture(
            &store,
            &p,
            &binding,
            "#Beta Start independent work",
            Some(reply.clone()),
        );
        let other = worker(store.conversation_route(100, &explicit, &p, None).unwrap());
        assert_eq!(other.target.thread_id, 8);
        assert_eq!(other.relation, RequestRelation::New);
        let mut forged = reply.clone();
        forged.revision = "0".repeat(64);
        assert!(
            store
                .conversation_input_capture_reply(
                    100,
                    p.entry(),
                    &binding,
                    &Uuid::now_v7().to_string(),
                    "Forged focus",
                    Some(forged)
                )
                .is_err()
        );
        assert!(
            store
                .conversation_input_capture_reply(
                    100,
                    p.entry(),
                    &binding,
                    &amended,
                    "Use requirement17 instead",
                    None
                )
                .is_err()
        );
        assert!(
            !store
                .conversation_input_capture_reply(
                    100,
                    p.entry(),
                    &binding,
                    &amended,
                    "Use requirement17 instead",
                    Some(reply)
                )
                .unwrap()
                .1
        );
    }
    #[test]
    fn ambiguous_route_survives_restart_and_accepts_one_explicit_choice() {
        let (file, store, p, binding) = setup();
        let id = capture(
            &store,
            &p,
            &binding,
            "#Unknown Keep this exact source",
            None,
        );
        assert!(
            store
                .conversation_route(100, &id, &p, None)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .conversation_input_read(100, p.entry(), &id)
                .unwrap()
                .phase,
            "awaiting_target"
        );
        drop(store);
        let reopened = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let selected = worker(
            reopened
                .conversation_route(100, &id, &p, Some("t8"))
                .unwrap(),
        );
        assert_eq!(selected.target.thread_id, 8);
        assert!(
            reopened
                .conversation_route(100, &id, &p, Some("t7"))
                .is_err()
        );
        assert!(
            reopened
                .conversation_route(100, &id, &p, Some("t8"))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            reopened
                .conn
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM interaction_instructions", [], |r| r
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            1
        );
        let plain = capture(
            &reopened,
            &p,
            &binding,
            "A literal quoted #Alpha is ordinary conversation",
            None,
        );
        assert!(
            reopened
                .conversation_route(100, &plain, &p, None)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            reopened
                .conversation_input_read(100, p.entry(), &plain)
                .unwrap()
                .phase,
            "retained"
        );
    }
    #[test]
    fn captured_reply_cannot_follow_deleted_recreated_target_or_restored_owner() {
        let (_file, store, p, binding) = setup();
        let parent = capture(&store, &p, &binding, "#Alpha Initial", None);
        worker(store.conversation_route(100, &parent, &p, None).unwrap());
        let reply = store
            .conversation_continuation(100, p.entry(), &parent)
            .unwrap()
            .unwrap();
        let child = capture(
            &store,
            &p,
            &binding,
            "Continue exact original request",
            Some(reply),
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM sessions WHERE thread_id=7", [])
            .unwrap();
        let key = SessionKey::new(100, Some(7));
        store
            .ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap();
        store
            .set_session_codex_thread(key, "replacement-native")
            .unwrap();
        assert!(store.conversation_route(100, &child, &p, None).is_err());
        let held = capture(&store, &p, &binding, "#Unknown Waiting", None);
        store.conversation_route(100, &held, &p, None).unwrap();
        store.conn.lock().unwrap().execute_batch("UPDATE users SET allowed=0 WHERE tg_user_id=100; UPDATE users SET allowed=1 WHERE tg_user_id=100;").unwrap();
        assert!(
            store
                .conversation_route(100, &held, &p, Some("t8"))
                .is_err()
        );
    }
    #[test]
    fn held_focus_retires_on_native_and_target_owner_aba_without_retiring_entry() {
        for change in ["native", "owner"] {
            let (_file, store, p, binding) = setup();
            let first = capture(&store, &p, &binding, "#Alpha Original work", None);
            worker(store.conversation_route(100, &first, &p, None).unwrap());
            let reply = store
                .conversation_continuation(100, p.entry(), &first)
                .unwrap()
                .unwrap();
            let held = capture(
                &store,
                &p,
                &binding,
                "Delayed amendment",
                Some(reply.clone()),
            );
            let override_input = capture(
                &store,
                &p,
                &binding,
                "#Beta Explicit independent destination",
                Some(reply),
            );
            if change == "native" {
                let target = SessionKey::new(100, Some(7));
                store
                    .set_session_codex_thread(target, "replacement")
                    .unwrap();
                store.set_session_codex_thread(target, "native-7").unwrap();
            } else {
                store.conn.lock().unwrap().execute_batch("UPDATE sessions SET creator_user_id=101 WHERE thread_id=7;UPDATE sessions SET creator_user_id=100 WHERE thread_id=7;").unwrap();
            }
            assert!(
                store
                    .conversation_input_read(100, p.entry(), &held)
                    .unwrap()
                    .focus
                    .unwrap()
                    .retired
            );
            assert!(store.conversation_route(100, &held, &p, None).is_err());
            let explicit = worker(
                store
                    .conversation_route(100, &override_input, &p, None)
                    .unwrap(),
            );
            assert_eq!(explicit.target.thread_id, 8);
            assert_eq!(explicit.relation, RequestRelation::New);
            // Retirement is specific to the selected pending reply. Fresh work
            // still resolves the logical session's current generation.
            let fresh = capture(&store, &p, &binding, "#Alpha Fresh instruction", None);
            worker(store.conversation_route(100, &fresh, &p, None).unwrap());
        }
    }
    #[test]
    fn reply_while_first_worker_native_is_preparing_preserves_request_lineage() {
        for establish_before_admission in [false, true] {
            let (_file, store, p, binding) = setup();
            store.conn.lock().unwrap().execute_batch("UPDATE sessions SET codex_thread_id=NULL,force_fresh_thread=1 WHERE thread_id=7;").unwrap();
            let id = capture(&store, &p, &binding, "#Alpha First work", None);
            let first = worker(store.conversation_route(100, &id, &p, None).unwrap());
            let reply = store
                .conversation_continuation(100, p.entry(), &id)
                .unwrap()
                .unwrap();
            let amendment = capture(
                &store,
                &p,
                &binding,
                "Correction while first thread starts",
                Some(reply),
            );
            if establish_before_admission {
                store
                    .set_session_codex_thread(
                        SessionKey::new(100, Some(7)),
                        "first-established-native",
                    )
                    .unwrap();
            }
            let amended = worker(store.conversation_route(100, &amendment, &p, None).unwrap());
            assert_eq!(amended.relation, RequestRelation::Amends(first.requests));
        }
    }
    #[test]
    fn clarification_without_original_execution_scope_never_claims_inactivity() {
        let (_file, store, p, binding) = setup();
        let id = capture(&store, &p, &binding, "#Unknown /interrupt", None);
        assert!(
            store
                .conversation_route(100, &id, &p, None)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            store.conversation_route(100, &id, &p, Some("t7")).unwrap(),
            Some(ConversationRouteAction::Interrupt(_))
        ));
        assert_eq!(
            store
                .conversation_interruption_apply(100, &id, |_, _| None)
                .unwrap(),
            None
        );
        assert_eq!(
            store
                .conversation_input_read(100, p.entry(), &id)
                .unwrap()
                .routing
                .unwrap()
                .phase,
            "scope_unavailable"
        );
        assert!(
            store
                .conversation_interruption_apply(100, &id, |_, _| panic!(
                    "Must never select a newer execution"
                ))
                .is_err()
        );
    }
    #[test]
    fn typed_stop_order_for_a_selected_topic_is_its_scoped_interruption_never_a_prompt() {
        let (_file, store, p, binding) = setup();
        for text in ["#Alpha pará", "#Alpha para. pará ! PARÁ !", "#Alpha stop"] {
            let id = capture(&store, &p, &binding, text, None);
            assert!(
                matches!(
                    store.conversation_route(100, &id, &p, None).unwrap(),
                    Some(ConversationRouteAction::Interrupt(key)) if key.thread_id == 7
                ),
                "{text}"
            );
            assert_eq!(
                store
                    .conversation_interruption_apply(100, &id, |_, _| Some(true))
                    .unwrap(),
                Some(true)
            );
            // Settled as a control: routing it again neither interrupts nor submits.
            assert!(
                store
                    .conversation_route(100, &id, &p, None)
                    .unwrap()
                    .is_none()
            );
        }
        let ordinary = capture(&store, &p, &binding, "#Alpha para mañana", None);
        assert!(!matches!(
            store.conversation_route(100, &ordinary, &p, None).unwrap(),
            Some(ConversationRouteAction::Interrupt(_))
        ));
    }

    /// #1788: what a recording that had waited says stops nothing, whatever it
    /// says; it goes to its conversation as what was said. The same words given
    /// in time are the order they were.
    #[test]
    fn a_recording_that_had_waited_goes_as_what_it_says_never_as_an_order() {
        let (_file, store, p, binding) = setup();
        for late in [None, Some(true)] {
            let id = uuid::Uuid::now_v7().to_string();
            let clip = |late| crate::store::ConversationVoice {
                transcription_profile: None,
                avatar_interrupt: None,
                late,
                preserve_original: None,
                audio_sha256: "a".repeat(64),
                mime: "audio/ogg".into(),
                capture_stop: None,
                transcription: None,
            };
            let taken = |late| {
                let (input, fresh) = store
                    .conversation_voice_capture(100, p.entry(), &binding, &id, clip(late), true)
                    .unwrap();
                (input.voice.unwrap().late, fresh)
            };
            assert_eq!(taken(late), (late, true));
            // Sent again it is the same recording, and what it was first.
            assert_eq!(taken(Some(true)), (late, false));
            assert_eq!(taken(None), (late, false));
            let proof = crate::voice::TranscriptSource {
                audio_sha256: "a".repeat(64),
                telegram_file_id: None,
                capture_id: Some(id.clone()),
                capture_stop: None,
                configured_transcriber: "synthetic/asr".into(),
                actual_transcriber: None,
                committed_at: crate::store::now_string(),
                audio_millis: 100,
                preparation_millis: 1,
                transcription_millis: 1,
                interpretation: "machine, not exact written speech".into(),
            };
            store
                .conversation_voice_commit(100, &id, "#Alpha pará", proof)
                .unwrap();
            let route = store.conversation_route(100, &id, &p, None).unwrap();
            if late.is_none() {
                assert!(matches!(route, Some(ConversationRouteAction::Interrupt(_))));
            } else {
                assert!(worker(route).text.contains("pará"));
            }
        }
    }

    #[test]
    fn scoped_interruption_applies_once_under_current_authority_and_never_rearms() {
        let (_file, store, p, binding) = setup();
        let id = capture(&store, &p, &binding, "#Alpha /interrupt", None);
        assert!(matches!(
            store.conversation_route(100, &id, &p, None).unwrap(),
            Some(ConversationRouteAction::Interrupt(_))
        ));
        let mut calls = 0;
        assert!(
            store
                .conversation_interruption_apply(100, &id, |_, key| {
                    assert_eq!(key.thread_id, 7);
                    calls += 1;
                    Some(true)
                })
                .unwrap()
                .unwrap()
        );
        assert_eq!(calls, 1);
        assert!(
            store
                .conversation_interruption_apply(100, &id, |_, _| {
                    calls += 1;
                    Some(true)
                })
                .is_err()
        );
        assert_eq!(calls, 1);
        assert!(
            store
                .conversation_route(100, &id, &p, None)
                .unwrap()
                .is_none()
        );
        let retired = capture(&store, &p, &binding, "#Beta /interrupt", None);
        store.conversation_route(100, &retired, &p, None).unwrap();
        store.conn.lock().unwrap().execute_batch("UPDATE users SET allowed=0 WHERE tg_user_id=100;UPDATE users SET allowed=1 WHERE tg_user_id=100;").unwrap();
        assert!(
            store
                .conversation_interruption_apply(100, &retired, |_, _| {
                    calls += 1;
                    Some(true)
                })
                .is_err()
        );
        assert_eq!(calls, 1);
    }
}
