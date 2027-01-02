//! Canonical native output identity for the integrating conversation.
//!
//! Native completion records describe observed items, not which instructions a
//! worker incorporated. Request coverage and publication are separate states.
use super::*;
use anyhow::bail;

#[allow(clippy::too_many_arguments)]
pub(super) fn record_native_message_on(
    conn: &Connection,
    local_turn: i64,
    thread: &str,
    turn: &str,
    item: &str,
    phase: Option<&str>,
    text: &str,
) -> Result<bool> {
    if thread.is_empty() || turn.is_empty() || item.is_empty() {
        return Err(anyhow!("native output identity is incomplete"));
    }
    let bound: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM turns WHERE id=?1 AND native_thread_id=?2)",
        params![local_turn, thread],
        |r| r.get(0),
    )?;
    if !bound {
        return Err(anyhow!("native output does not match the owning execution"));
    }
    // A return binding can belong to an earlier human turn on this native
    // thread. It does not authorize progress from an internal-only execution.
    let attributed_steer = item
        .strip_prefix("claude-correction:")
        .and_then(|suffix| suffix.split_once(':'))
        .map(|(id, _)| id);
    let internal_only: bool = conn.query_row(
        &format!(
            "SELECT ({}) OR EXISTS(SELECT 1 FROM interaction_instructions i
                JOIN interaction_session_authors a ON a.input_id=i.input_id
                WHERE i.id=?2 AND i.session_id=t.session_id AND i.phase='accepted'
                  AND json_extract(i.doc,'$.local_turn')=t.id
                  AND json_extract(i.doc,'$.native_turn')=?3)
             FROM turns t WHERE t.id=?1",
            super::presentation::ONLY_INTERNAL_HANDOFF
        ),
        params![local_turn, attributed_steer, turn],
        |row| row.get(0),
    )?;
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO interaction_native_messages
             (native_thread,native_turn,item_id,local_turn,phase,text,observed_at,internal_handoff,presentation_input)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,(SELECT p.source_input FROM conversation_returns p
               JOIN conversation_inputs c ON c.id=p.source_input AND c.human_id=p.human_id
               JOIN turns t ON t.id=?4 WHERE p.native_thread=?1 AND p.human_id=t.from_user_id AND ?8=0 AND t.execution_harness='codex'))",
        params![thread, turn, item, local_turn, phase, text, now_string(),internal_only],
    )? == 1;
    if inserted {
        // An independently admitted human retains their presentation lifetime,
        // including when a worker return joins the SAME physical turn. Freeze
        // its source association separately so useful returning commentary can
        // reach voice without promoting ordinary progress or changing audience.
        let sources = super::workflows::native_return_sources_on(conn, local_turn)?;
        if !sources.is_empty() {
            conn.execute("UPDATE interaction_native_messages SET native_return_sources=?4 WHERE native_thread=?1 AND native_turn=?2 AND item_id=?3",params![thread,turn,item,serde_json::to_string(&sources)?])?;
        }
        if let Some(marker) = super::workflows::native_publication_on(conn, local_turn)? {
            conn.execute("UPDATE interaction_native_messages SET presentation_input=?4 WHERE native_thread=?1 AND native_turn=?2 AND item_id=?3",params![thread,turn,item,marker])?;
        }
    }
    if !inserted {
        let matches: bool = conn.query_row(
            "SELECT phase IS ?4 AND text=?5 FROM interaction_native_messages
                 WHERE native_thread=?1 AND native_turn=?2 AND item_id=?3",
            params![thread, turn, item, phase, text],
            |r| r.get(0),
        )?;
        if !matches {
            return Err(anyhow!(
                "completed native item identity was reused with different content"
            ));
        }
    }
    super::topic_publications::native_on(conn, local_turn, thread, turn, item, text)?;
    Ok(inserted)
}

pub(super) fn admit_on(
    tx: &Connection,
    source: &crate::interaction::SourceInput,
    target: SessionKey,
    relation: crate::interaction::RequestRelation,
    instance: &str,
) -> Result<(crate::interaction::Instruction, bool)> {
    admit_selected_on(tx, source, target, relation, instance, None, None)
}

pub(super) fn admit_selected_on(
    tx: &Connection,
    source: &crate::interaction::SourceInput,
    target: SessionKey,
    relation: crate::interaction::RequestRelation,
    instance: &str,
    portable: Option<&super::ConversationInput>,
    route: Option<crate::interaction::ForegroundAdmission<'_>>,
) -> Result<(crate::interaction::Instruction, bool)> {
    admit_selected_with_origin_on(
        tx, source, target, relation, instance, portable, route, None, true,
    )
}

pub(super) fn admit_local_session_on(
    tx: &Connection,
    source: &crate::interaction::SourceInput,
    target: SessionKey,
    relation: crate::interaction::RequestRelation,
    instance: &str,
    route: Option<crate::interaction::ForegroundAdmission<'_>>,
    parent_epoch: &str,
) -> Result<(crate::interaction::Instruction, bool)> {
    anyhow::ensure!(
        matches!(
            source.channel.as_str(),
            "local-session"
                | "local-session-result"
                | "local-quota-recovery"
                | "local-goal-continuation"
                | super::late_originals::LATE_CHANNEL
                | "local-rollout-continuation"
                | super::FLAG_RETURN_CHANNEL
        ) && source.update_id.is_none()
            && source.tribu_source.is_none()
            && source.transcription.is_none()
            && source.telegram_files.is_empty(),
        "Invalid attributed local session source"
    );
    admit_selected_with_origin_on(
        tx,
        source,
        target,
        relation,
        instance,
        None,
        route,
        Some(parent_epoch),
        true,
    )
}

pub(super) fn retain_direct_parent_on(
    tx: &Connection,
    source: &crate::interaction::SourceInput,
    target: SessionKey,
    instance: &str,
) -> Result<(crate::interaction::Instruction, bool)> {
    let mut unplanned = source.clone();
    unplanned.target_sessions.clear();
    admit_selected_with_origin_on(
        tx,
        &unplanned,
        target,
        crate::interaction::RequestRelation::New,
        instance,
        None,
        None,
        None,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn admit_selected_with_origin_on(
    tx: &Connection,
    source: &crate::interaction::SourceInput,
    target: SessionKey,
    relation: crate::interaction::RequestRelation,
    instance: &str,
    portable: Option<&super::ConversationInput>,
    route: Option<crate::interaction::ForegroundAdmission<'_>>,
    parent_epoch: Option<&str>,
    select_return: bool,
) -> Result<(crate::interaction::Instruction, bool)> {
    use crate::interaction::{Instruction, RequestRelation};
    super::matrix::unclaimed_on(
        tx,
        source.human_id,
        &source.channel,
        &source.event_id,
        source.update_id,
    )?;
    let claude =
        route.is_some_and(|(engine, _, _)| engine == crate::interaction::ForegroundEngine::Claude);
    let agy_images = route.is_some_and(|(_, _, agy)| agy);
    let conversation_original = (source.channel == "conversation")
        .then(|| super::conversation_inputs::read_on(tx, &source.event_id, source.human_id))
        .transpose()?;
    if (source.text.trim().is_empty()
        && source.telegram_files.is_empty()
        && !((claude || agy_images)
            && conversation_original
                .as_ref()
                .is_some_and(|input| !input.files.is_empty())))
        || (!source.telegram_files.is_empty()
            && (source.update_id.is_none() || (!claude && !agy_images)))
        || (!source.telegram_album_members.is_empty()
            && (source.telegram_files.is_empty() || !source.channel.starts_with("telegram:")))
        || source.text.len() > 256 * 1024
        || source.channel.is_empty()
        || source.channel.len() > 64
        || source.event_id.is_empty()
        || source.event_id.len() > 256
        || source.human_id <= 0
        || source.origin.chat_id == 0
        || source.origin.thread_id < 0
        || source.origin.message_id.is_some_and(|id| id <= 0)
        || (source.origin.message_id.is_none()
            && !matches!(
                source.channel.as_str(),
                "conversation"
                    | "local-session"
                    | "local-session-result"
                    | "local-quota-recovery"
                    | "local-goal-continuation"
                    | super::late_originals::LATE_CHANNEL
                    | "local-rollout-continuation"
                    | super::FLAG_RETURN_CHANNEL
                    | super::session_requests::GENERAL_DELIVERY_CHANNEL
                    | super::session_requests::NEW_ENGINE_CHANNEL
            ))
        || source.update_id.is_some_and(|id| id < 0)
        || relation.requests().len() > 64
        || (select_return && source.target_sessions.is_empty())
        || source.target_sessions.len() > 64
        || source
            .target_sessions
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            != source.target_sessions.len()
    {
        return Err(anyhow!("Invalid interaction input"));
    }
    let mut creation_target = false;
    if select_return {
        let reference = source
            .update_id
            .map(crate::interaction::InputReference::Telegram)
            .unwrap_or_else(|| {
                crate::interaction::InputReference::Conversation(source.event_id.clone())
            });
        let reserved:Option<(String,Option<i64>,i64,String)>=tx.query_row("SELECT phase,topic,entry_chat,doc FROM interaction_creations WHERE human_id=?1 AND input_update=?2",params![source.human_id,reference],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        if let Some((phase, topic, chat, raw)) = reserved {
            let intent: serde_json::Value = serde_json::from_str(&raw)?;
            anyhow::ensure!(
                intent["context"]["empty_profile"].is_null()
                    || topic != Some(target.thread_id)
                    || chat != target.chat_id,
                "Empty topic creation original cannot become its first input"
            );
            if let Some(prior) = intent.get("prior_dispatch") {
                use sha2::{Digest, Sha256};
                if prior["source_sha256"]
                    != format!(
                        "{:x}",
                        Sha256::digest(serde_json::to_string(source)?.as_bytes())
                    )
                {
                    bail!("Creation cannot replace the retained dispatch source");
                }
                // Existing destinations keep their exact immutable source.
                // Only the operation's confirmed topic may be added to it.
                creation_target = matches!(phase.as_str(), "topic_known" | "ready")
                    && topic == Some(target.thread_id)
                    && chat == target.chat_id;
            } else if !matches!(phase.as_str(), "topic_known" | "ready")
                || topic != Some(target.thread_id)
                || chat != target.chat_id
                || source.target_sessions.len() != 1
            {
                return Err(anyhow!("Original input has an immutable creation plan"));
            }
        }
    }

    if let Some(transcription) = &source.transcription
        && source.channel != "conversation"
    {
        let update = source
            .update_id
            .context("Voice source lacks original ingress")?;
        let raw: String = tx.query_row(
            "SELECT payload_json FROM incoming_updates WHERE update_id=?1",
            [update],
            |r| r.get(0),
        )?;
        let original: crate::telegram::Update = serde_json::from_str(&raw)?;
        let (content, proof) = super::voice::content_on(tx, &original, source.human_id)?;
        let body = crate::interaction::explicit_selector(&content).map(|(_, body)| body);
        if proof.as_ref() != Some(transcription)
            || (source.text != content && body != Some(source.text.as_str()))
        {
            bail!("Voice input does not match committed interpretation");
        }
    }
    let mut source_epoch = parent_epoch.map(str::to_owned);
    if let Some(original) = conversation_original {
        if route.is_some() && !claude && !(original.files.is_empty() && original.visual.is_none()) {
            anyhow::ensure!(
                agy_images
                    && original.paired_actor
                    && original
                        .files
                        .iter()
                        .all(|file| matches!(file.mime.as_str(), "image/png" | "image/jpeg")),
                "The selected route cannot receive these attachments"
            );
        }
        if portable.is_some_and(|input| {
            input.portable.is_some() && input.id == original.id && input.human == original.human
        }) {
            super::conversation_inputs::eligible_dispatched_source_on(tx, &original, instance)?;
        } else {
            super::conversation_inputs::eligible_on(tx, &original)?;
        }
        source_epoch = Some(original.epoch.clone());
        if source.update_id.is_some()
            || source.transcription
                != original
                    .voice
                    .as_ref()
                    .and_then(|v| v.transcription.clone())
            || source.origin.message_id.is_some()
            || original.entry.chat_id != source.origin.chat_id
            || original.entry.thread_id != source.origin.thread_id
            || original.text != source.text
        {
            bail!("Canonical routing source does not match its original");
        }
    }
    if route.is_some() && source.channel != "conversation" && parent_epoch.is_none() {
        source_epoch = Some(
            super::routed_portable::telegram_original_epoch(tx, source, target)?
                .context("Portable Telegram source does not match its retained original")?,
        );
    } else if route.is_some() {
        anyhow::ensure!(
            source.tribu_source.is_none() && source.update_id.is_none(),
            "The routed portable worker requires a local retained conversation original"
        );
    }
    let id = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!(
            "telecodex:interaction:{}:{}",
            source.channel, source.event_id
        )
        .as_bytes(),
    )
    .to_string();
    let raw_source = serde_json::to_string(source)?;
    let target_row: Option<(i64, Option<String>)> = tx.query_row(
        "SELECT s.id,s.codex_thread_id FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
         WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1
         AND (?4 OR s.codex_thread_id IS NOT NULL OR s.force_fresh_thread=1
              OR EXISTS(SELECT 1 FROM bot_state b WHERE b.key='engine_flag_born:'||s.chat_id||':'||s.thread_id))",
        params![target.chat_id,target.thread_id,source.human_id,route.is_some()], |r| Ok((r.get(0)?,r.get(1)?)),
    ).optional()?;
    let (session, native) =
        target_row.context("Interaction target is not an owned bound session")?;
    if select_return && !source.target_sessions.contains(&session) && !creation_target {
        return Err(anyhow!(
            "Destination is outside the immutable selected target plan"
        ));
    }
    let existing: Option<(String, String, String)> = tx.query_row(
        "SELECT s.doc,i.doc,i.phase FROM interaction_sources s JOIN interaction_instructions i ON i.input_id=s.id
         WHERE s.id=?1 AND i.session_id=?2", params![id,session],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    ).optional()?;
    if let Some((old_source, old_instruction, phase)) = existing {
        let mut previous: Instruction = serde_json::from_str(&old_instruction)?;
        if !source_plan_matches(source, &raw_source, &old_source, select_return)?
            || previous.relation != relation
        {
            return Err(anyhow!("Interaction source identity is immutable"));
        }
        previous.phase = phase.as_str().try_into()?;
        return Ok((previous, false));
    }
    let old_source: Option<String> = tx
        .query_row(
            "SELECT doc FROM interaction_sources WHERE id=?",
            [&id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(old) = old_source.as_ref().filter(|old| *old != &raw_source) {
        let retained: crate::interaction::SourceInput = serde_json::from_str(old)?;
        if !source_plan_matches(source, &raw_source, old, false)?
            || (select_return && !retained.target_sessions.is_empty())
        {
            return Err(anyhow!("Interaction source identity is immutable"));
        }
        if select_return {
            // An accepted direct parent records receipt before any destinations
            // are chosen. The first real routing plan freezes them once.
            tx.execute(
                "UPDATE interaction_sources SET doc=?2 WHERE id=?1",
                params![id, raw_source],
            )?;
        }
    }
    let mut target_execution = super::execution::binding_on(tx, target, source.human_id)?
        .context("Interaction target execution is unavailable")?
        .execution;
    if target_execution.conversation_id != session {
        bail!("Interaction target selection changed");
    }
    if let Some((engine, body, _)) = route {
        target_execution.harness = engine.harness();
        target_execution.body = Some(body.clone());
        target_execution.native_session = None;
    }
    if select_return
        && source.origin.message_id.is_none()
        && let Some(native) = target_execution.native_session.as_deref()
    {
        super::conversation_inputs::select_return_on(
            tx,
            source.human_id,
            native,
            &source.event_id,
        )?;
    }
    let instruction_id =
        Uuid::new_v5(&Uuid::NAMESPACE_URL, format!("{id}:{session}").as_bytes()).to_string();
    let requests = match &relation {
        RequestRelation::New => vec![instruction_id.clone()],
        RequestRelation::Amends(ids) | RequestRelation::Context(ids) => {
            if ids.is_empty()
                || ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len()
            {
                return Err(anyhow!(
                    "An amendment/context must identify distinct existing requests"
                ));
            }
            for request in ids {
                let valid:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM interaction_requests WHERE id=?1 AND session_id=?2 AND human_id=?3)",params![request,session,source.human_id],|r|r.get(0))?;
                if !valid {
                    return Err(anyhow!(
                        "Interaction relation crosses request ownership or destination"
                    ));
                }
            }
            ids.clone()
        }
    };
    let sequence: i64 = tx.query_row(
        "SELECT COALESCE(MAX(sequence),0)+1 FROM interaction_instructions WHERE session_id=?",
        [session],
        |r| r.get(0),
    )?;
    let instruction = Instruction {
        id: instruction_id,
        input_id: id.clone(),
        human_id: source.human_id,
        target_session: session,
        target,
        target_execution: Some(target_execution),
        sequence,
        relation,
        requests,
        text: source.text.clone(),
        origin: source.origin.clone(),
        phase: crate::interaction::TransportPhase::Queued,
        admission_epoch: source_epoch,
        subscription_limit: None,
        context_unavailable: false,
        goal_control_unavailable: false,
        claude_goal_control: None,
        claude_goal_resume: None,
        native_tool_declined: false,
        local_turn: None,
        native_thread: if route.is_none() { native } else { None },
        native_turn: None,
        native_input_accepted: false,
        native_muse_command_id: None,
        recovered_claude_session: None,
        codex_recovery_refusal: None,
        codex_successor_reservation: None,
        owner_retirement: None,
        new_core_journal: None,
        moved: None,
    };
    tx.execute("INSERT OR IGNORE INTO interaction_sources(id,human_id,update_id,channel,event_id,origin_chat,origin_thread,origin_message,doc,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",params![id,source.human_id,source.update_id,source.channel,source.event_id,source.origin.chat_id,source.origin.thread_id,source.origin.message_id,raw_source,now_string()])?;
    tx.execute("INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id) VALUES(?1,?2,?3,?4,'queued',?5,?6)",params![instruction.id,instruction.input_id,session,sequence,serde_json::to_string(&instruction)?,instance])?;
    if matches!(instruction.relation, RequestRelation::New) {
        tx.execute(
            "INSERT INTO interaction_requests(id,input_id,session_id,human_id) VALUES(?1,?2,?3,?4)",
            params![
                instruction.id,
                instruction.input_id,
                session,
                source.human_id
            ],
        )?;
    }
    for request in &instruction.requests {
        tx.execute(
            "INSERT INTO interaction_request_links(instruction_id,request_id) VALUES(?1,?2)",
            params![instruction.id, request],
        )?;
    }
    Ok((instruction, true))
}

fn source_plan_matches(
    source: &crate::interaction::SourceInput,
    raw_source: &str,
    retained: &str,
    selected_plan: bool,
) -> Result<bool> {
    if selected_plan || raw_source == retained {
        return Ok(raw_source == retained);
    }
    let mut old: crate::interaction::SourceInput = serde_json::from_str(retained)?;
    old.target_sessions.clone_from(&source.target_sessions);
    Ok(old == *source)
}

// A direct-acceptance row has the original but no selected target plan.
pub(super) fn selected_local_dispatch_on(
    conn: &Connection,
    human: i64,
    channel: &str,
    event: &str,
    update: Option<i64>,
) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_sources
         WHERE human_id=?1 AND json_array_length(doc,'$.target_sessions')>0
           AND ((?4 IS NOT NULL AND update_id=?4) OR (?4 IS NULL AND channel=?2 AND event_id=?3)))",
        params![human, channel, event, update],
        |r| r.get(0),
    )?)
}

pub(super) fn instruction_on(
    conn: &Connection,
    id: &str,
    human: i64,
) -> Result<Option<crate::interaction::Instruction>> {
    let raw:Option<(String,String)>=conn.query_row("SELECT i.doc,i.phase FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id WHERE i.id=?1 AND s.human_id=?2",params![id,human],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
    raw.map(|(doc, phase)| {
        let mut instruction: crate::interaction::Instruction = serde_json::from_str(&doc)?;
        instruction.phase = phase.as_str().try_into()?;
        Ok(instruction)
    })
    .transpose()
}

pub(super) fn target_execution_allowed_on(
    conn: &Connection,
    input: &crate::interaction::Instruction,
) -> Result<bool> {
    target_execution_matches_on(conn, input, None)
}

pub(super) fn target_execution_matches_on(
    conn: &Connection,
    input: &crate::interaction::Instruction,
    native: Option<&str>,
) -> Result<bool> {
    let Some(selected) = input.target_execution.as_ref() else {
        return Ok(true);
    };
    Ok(
        super::execution::binding_on(conn, input.target, input.human_id)?.is_some_and(|current| {
            let current = current.execution;
            current.conversation_id == selected.conversation_id
                && current.revision == selected.revision
                && (current.harness == selected.harness
                    || (selected.harness.is_portable()
                        && selected.body.is_some()
                        && native.is_none()))
                && selected
                    .native_session
                    .as_ref()
                    .is_none_or(|id| current.native_session.as_ref() == Some(id))
                && native.is_none_or(|observed| {
                    current
                        .native_session
                        .as_deref()
                        .is_none_or(|id| id == observed)
                })
        }),
    )
}

pub(super) fn queued_root_allowed_on(
    conn: &Connection,
    id: &str,
    request: &TurnRequest,
    session: i64,
) -> Result<bool> {
    let raw: Option<String> = conn.query_row(
        "SELECT i.doc FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id
         WHERE i.id=?1 AND i.session_id=?2 AND i.phase='queued' AND s.human_id=?3",
        params![id, session, request.from_user_id], |row| row.get(0),
    ).optional()?;
    let Some(raw) = raw else {
        return Ok(false);
    };
    let input: crate::interaction::Instruction = serde_json::from_str(&raw)?;
    Ok(input.target == request.session_key && target_execution_allowed_on(conn, &input)?)
}

pub(super) fn recover_on(
    conn: &Connection,
    id: &str,
    human: i64,
    instance: &str,
    paired: bool,
) -> Result<bool> {
    use crate::interaction::{Instruction, TransportPhase};
    let row: Option<String> = conn.query_row(
        "SELECT i.doc FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id
         JOIN sessions t ON t.id=i.session_id JOIN users u ON u.tg_user_id=t.creator_user_id
         WHERE i.id=?1 AND s.human_id=?2 AND u.tg_user_id=?2 AND u.allowed=1
         AND i.phase='retained_unsent'
         AND json_type(i.doc,'$.late_context') IS NULL",
        params![id,human],|r|r.get(0),
    ).optional()?;
    let Some(doc) = row else {
        return Ok(false);
    };
    let mut instruction: Instruction = serde_json::from_str(&doc)?;
    if !target_execution_allowed_on(conn, &instruction)? {
        return Ok(false);
    }
    if instruction
        .target_execution
        .as_ref()
        .is_some_and(|binding| binding.harness.is_portable())
    {
        let source = super::routing::source_on(conn, id, human)?;
        if source.update_id.is_some() {
            return Ok(false);
        }
        if !paired
            && instruction
                .target_execution
                .as_ref()
                .is_some_and(|binding| binding.harness == crate::execution::Harness::Claude)
            && source.channel == "conversation"
            && super::conversation_inputs::read_on(conn, &source.event_id, human)?.paired_actor
        {
            bail!("Only the paired human can requeue this retained original");
        }
    }
    instruction.phase = TransportPhase::Queued;
    instruction.local_turn = None;
    instruction.native_turn = None;
    instruction.context_unavailable = false;
    instruction.admission_epoch = None;
    instruction.codex_recovery_refusal = None;
    instruction.codex_successor_reservation = None;
    conn.execute(
        "UPDATE interaction_instructions SET phase='queued',doc=?2,instance_id=?3 WHERE id=?1",
        params![id, serde_json::to_string(&instruction)?, instance],
    )?;
    Ok(true)
}

/// Cancels what was never sent. Whether it was so.
pub(super) fn cancel_unsent_on(conn: &Connection, id: &str, human: i64) -> Result<bool> {
    use crate::interaction::{Instruction, TransportPhase};
    let doc: Option<String> = conn.query_row(
        "SELECT i.doc FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id JOIN users u ON u.tg_user_id=s.human_id WHERE i.id=?1 AND s.human_id=?2 AND u.allowed=1 AND i.phase IN ('queued','retained_unsent')",
        params![id,human], |r| r.get(0),
    ).optional()?;
    let Some(doc) = doc else {
        return Ok(false);
    };
    let mut instruction: Instruction = serde_json::from_str(&doc)?;
    instruction.phase = TransportPhase::Cancelled;
    conn.execute(
        "UPDATE interaction_instructions SET phase='cancelled',doc=?2 WHERE id=?1",
        params![id, serde_json::to_string(&instruction)?],
    )?;
    Ok(true)
}

impl Store {
    pub(super) fn init_interaction(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS interaction_native_messages(
                native_thread TEXT NOT NULL,
                native_turn TEXT NOT NULL,
                item_id TEXT NOT NULL,
                local_turn INTEGER NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
                phase TEXT,
                text TEXT NOT NULL,
                observed_at TEXT NOT NULL,
                PRIMARY KEY(native_thread,native_turn,item_id)
             );
             CREATE INDEX IF NOT EXISTS interaction_native_messages_local
                ON interaction_native_messages(local_turn);
             CREATE TABLE IF NOT EXISTS interaction_sources(
                id TEXT PRIMARY KEY,human_id INTEGER NOT NULL,update_id INTEGER,
                channel TEXT NOT NULL,event_id TEXT NOT NULL,
                origin_chat INTEGER NOT NULL,origin_thread INTEGER NOT NULL,origin_message INTEGER,
                doc TEXT NOT NULL,created_at TEXT NOT NULL,UNIQUE(channel,event_id)
             );
             CREATE INDEX IF NOT EXISTS interaction_sources_reply ON interaction_sources(human_id,origin_chat,origin_thread,origin_message);
             CREATE TABLE IF NOT EXISTS interaction_instructions(
                id TEXT PRIMARY KEY,input_id TEXT NOT NULL REFERENCES interaction_sources(id),
                session_id INTEGER NOT NULL,sequence INTEGER NOT NULL,
                phase TEXT NOT NULL,doc TEXT NOT NULL,instance_id TEXT NOT NULL,
                UNIQUE(input_id,session_id),UNIQUE(session_id,sequence)
             );
             CREATE INDEX IF NOT EXISTS interaction_instructions_by_local_turn
                ON interaction_instructions(session_id,json_extract(doc,'$.local_turn')) WHERE phase='accepted';
             CREATE TABLE IF NOT EXISTS interaction_requests(
                id TEXT PRIMARY KEY,input_id TEXT NOT NULL REFERENCES interaction_sources(id),
                session_id INTEGER NOT NULL,human_id INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS interaction_request_links(
                instruction_id TEXT NOT NULL REFERENCES interaction_instructions(id),
                request_id TEXT NOT NULL REFERENCES interaction_requests(id),
                PRIMARY KEY(instruction_id,request_id)
             );",
            )?;
        {
            let conn = self.conn.lock().expect("store mutex poisoned");
            let presentation:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('interaction_native_messages') WHERE name='presentation_input')",[],|r|r.get(0))?;
            if !presentation {
                conn.execute_batch(
                    "ALTER TABLE interaction_native_messages ADD COLUMN presentation_input TEXT;",
                )?;
            }
            add_column_if_missing(
                &conn,
                "turns",
                "private_handoff",
                "INTEGER NOT NULL DEFAULT 0",
            )?;
            // Whose an answer of the new core is, when it is not the person's.
            add_column_if_missing(&conn, "turns", "asked_by", "TEXT")?;
            add_column_if_missing(
                &conn,
                "interaction_native_messages",
                "internal_handoff",
                "INTEGER",
            )?;
            let returns:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('interaction_native_messages') WHERE name='native_return_sources')",[],|r|r.get(0))?;
            if !returns {
                conn.execute_batch(
                    "ALTER TABLE interaction_native_messages ADD COLUMN native_return_sources TEXT;",
                )?;
            }
            let old:bool=conn.query_row("SELECT [notnull] FROM pragma_table_info('interaction_sources') WHERE name='origin_message'",[],|r|r.get(0))?;
            if old {
                // Rebuild only this constraint; keep every source, dependency and
                // receipt identity. Startup holds the sole store connection.
                conn.pragma_update(None, "foreign_keys", false)?;
                let migration=conn.execute_batch("BEGIN IMMEDIATE;
                    CREATE TABLE interaction_sources_nullable(id TEXT PRIMARY KEY,human_id INTEGER NOT NULL,update_id INTEGER,channel TEXT NOT NULL,event_id TEXT NOT NULL,origin_chat INTEGER NOT NULL,origin_thread INTEGER NOT NULL,origin_message INTEGER,doc TEXT NOT NULL,created_at TEXT NOT NULL,UNIQUE(channel,event_id));
                    INSERT INTO interaction_sources_nullable SELECT * FROM interaction_sources;
                    DROP TABLE interaction_sources;
                    ALTER TABLE interaction_sources_nullable RENAME TO interaction_sources;
                    CREATE INDEX interaction_sources_reply ON interaction_sources(human_id,origin_chat,origin_thread,origin_message);
                    COMMIT;");
                if migration.is_err() {
                    let _ = conn.execute_batch("ROLLBACK");
                }
                conn.pragma_update(None, "foreign_keys", true)?;
                migration?;
            }
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        super::routed_portable::recover_on(&tx, &self.instance_id)?;
        super::portable_rollout::preserve_restart_queue_on(&tx, &self.instance_id)?;
        super::rollout_continuation::mark_restart_cuts_on(&tx, &self.instance_id)?;
        tx.execute(
            "UPDATE interaction_instructions SET phase=CASE WHEN phase='queued' THEN 'retained_unsent' ELSE 'uncertain' END WHERE instance_id!=?1 AND phase IN ('queued','submitting','steering')",
            params![&self.instance_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn interaction_instruction(
        &self,
        id: &str,
        human: i64,
    ) -> Result<Option<crate::interaction::Instruction>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        instruction_on(&conn, id, human)
    }

    /// Withdraw only input that cannot have crossed the native submission fence.
    pub fn interaction_cancel_unsent(&self, id: &str, human: i64) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let cancelled = cancel_unsent_on(&tx, id, human)?;
        tx.commit()?;
        Ok(cancelled)
    }

    /// An original routed to a topic the new core owns is in the flag
    /// journal under `journal` (#1785): it is settled here (`cancelled`,
    /// with the journal receipt), so queue recovery never admits it again.
    /// Only a queued or known-unsent original changes; repeated, nothing.
    pub(crate) fn interaction_journaled_for_new_core(
        &self,
        id: &str,
        human: i64,
        journal: &str,
    ) -> Result<bool> {
        use crate::interaction::{Instruction, TransportPhase};
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT i.doc, i.phase FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id
                 WHERE i.id=?1 AND s.human_id=?2 AND i.phase IN ('queued','retained_unsent')",
                params![id, human],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((doc, previous)) = row else {
            return Ok(false);
        };
        let mut instruction: Instruction = serde_json::from_str(&doc)?;
        anyhow::ensure!(
            instruction.local_turn.is_none() && instruction.native_turn.is_none(),
            "An original this Gateway exposed is not settled by a journal item"
        );
        instruction.phase = TransportPhase::Cancelled;
        instruction.new_core_journal = Some(serde_json::json!({
            "journal": journal, "previous_phase": previous, "at": now_string(),
        }));
        let changed = tx.execute(
            "UPDATE interaction_instructions SET phase='cancelled',doc=?3 WHERE id=?1 AND phase=?2",
            params![id, previous, serde_json::to_string(&instruction)?],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn execution(store: &Store, thread: &str) -> i64 {
        let key = SessionKey::new(100, Some(7));
        let session = store
            .ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap();
        let id = store
            .record_turn_started(
                session.id,
                &TurnRequest {
                    session_key: key,
                    from_user_id: 100,
                    prompt: "A request".into(),
                    review_mode: None,
                },
            )
            .unwrap();
        store.record_turn_native_thread(id, thread).unwrap();
        id
    }

    #[test]
    fn distinct_items_survive_one_turn_and_repeated_observations() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let local = execution(&store, "thread");
        assert!(
            store
                .record_native_message(
                    local,
                    "thread",
                    "turn",
                    "A",
                    Some("final_answer"),
                    "First answer"
                )
                .unwrap()
        );
        assert!(
            !store
                .record_native_message(
                    local,
                    "thread",
                    "turn",
                    "A",
                    Some("final_answer"),
                    "First answer"
                )
                .unwrap()
        );
        assert!(
            store
                .record_native_message(
                    local,
                    "thread",
                    "turn",
                    "B",
                    Some("final_answer"),
                    "Second answer"
                )
                .unwrap()
        );
        assert!(
            store
                .record_native_message(
                    local,
                    "thread",
                    "turn",
                    "A",
                    Some("final_answer"),
                    "Conflicting answer"
                )
                .is_err()
        );
        drop(store);
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        assert!(
            !store
                .record_native_message(
                    local,
                    "thread",
                    "turn",
                    "A",
                    Some("final_answer"),
                    "First answer"
                )
                .unwrap()
        );
        let count: i64 = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM interaction_native_messages",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn unrelated_thread_and_incomplete_identity_cannot_be_recorded() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let local = execution(&store, "thread");
        assert!(
            store
                .record_native_message(local, "other", "turn", "A", None, "answer")
                .is_err()
        );
        assert!(
            store
                .record_native_message(local, "thread", "turn", "", None, "answer")
                .is_err()
        );
    }
    fn target(store: &Store, topic: i64, human: i64) -> SessionRecord {
        let key = SessionKey::new(100, Some(topic));
        store
            .ensure_session(key, human, &super::super::tests::defaults())
            .unwrap();
        store
            .set_session_codex_thread(key, &format!("native-{topic}"))
            .unwrap();
        store.get_session(key).unwrap().unwrap()
    }
    fn input(event: i64, targets: &[i64]) -> crate::interaction::SourceInput {
        crate::interaction::SourceInput {
            telegram_files: vec![],
            telegram_album_members: Vec::new(),
            tribu_source: None,
            transcription: None,
            channel: "telegram:test-bot".into(),
            event_id: event.to_string(),
            update_id: Some(event),
            human_id: 100,
            target_sessions: targets.to_vec(),
            origin: crate::interaction::ReturnRoute {
                chat_id: 100,
                thread_id: 1,
                message_id: Some(event),
            },
            text: format!("Instruction {event}"),
        }
    }
    fn local(store: &Store, target: &SessionRecord) -> i64 {
        let turn = store
            .record_turn_started(
                target.id,
                &TurnRequest {
                    session_key: target.key,
                    from_user_id: 100,
                    prompt: "Work".into(),
                    review_mode: None,
                },
            )
            .unwrap();
        store
            .record_turn_native_thread(turn, target.codex_thread_id.as_deref().unwrap())
            .unwrap();
        turn
    }

    #[test]
    fn source_return_plan_and_request_ownership_are_immutable() {
        use crate::interaction::RequestRelation as R;
        let file = tempfile::NamedTempFile::new().unwrap();
        let store =
            Store::open(file.path(), &[100, 200], &super::super::tests::defaults()).unwrap();
        let a = target(&store, 7, 100);
        let b = target(&store, 8, 100);
        let other = target(&store, 9, 200);
        let source = input(1, &[a.id]);
        let (instruction, _) = store.interaction_admit(&source, a.key, R::New).unwrap();
        let mut changed = source.clone();
        changed.origin.message_id = Some(999);
        assert!(store.interaction_admit(&changed, a.key, R::New).is_err());
        assert!(store.interaction_admit(&source, b.key, R::New).is_err());
        changed = source.clone();
        changed.target_sessions.push(b.id);
        assert!(store.interaction_admit(&changed, b.key, R::New).is_err());
        assert!(
            store
                .interaction_admit(&input(2, &[other.id]), other.key, R::New)
                .is_err()
        );
        assert!(
            store
                .interaction_admit(&input(3, &[b.id]), b.key, R::Amends(instruction.requests))
                .is_err()
        );
        let explicit = input(4, &[a.id, b.id]);
        assert!(store.interaction_admit(&explicit, a.key, R::New).unwrap().1);
        assert!(store.interaction_admit(&explicit, b.key, R::New).unwrap().1);
    }

    /// #1785: an original routed to a topic the new core owns is settled once
    /// it is in the flag journal, with the journal receipt: queue recovery
    /// never sees it queued again, and settling it again changes nothing.
    #[test]
    fn an_original_journaled_for_the_new_core_is_settled_once() {
        use crate::interaction::{RequestRelation as R, TransportPhase as P};
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let session = target(&store, 7, 100);
        let (instruction, _) = store
            .interaction_admit(&input(1, &[session.id]), session.key, R::New)
            .unwrap();
        assert_eq!(instruction.phase, P::Queued);
        let journal = format!("instruction:{}", instruction.id);
        assert!(
            store
                .interaction_journaled_for_new_core(&instruction.id, 100, &journal)
                .unwrap()
        );
        assert!(
            !store
                .interaction_journaled_for_new_core(&instruction.id, 100, &journal)
                .unwrap()
        );
        let kept = store
            .interaction_instruction(&instruction.id, 100)
            .unwrap()
            .unwrap();
        assert_eq!(kept.phase, P::Cancelled);
        assert_eq!(kept.new_core_journal.unwrap()["journal"], journal.as_str());
        // Another human's view changes nothing.
        assert!(
            !store
                .interaction_journaled_for_new_core(&instruction.id, 200, &journal)
                .unwrap()
        );
    }

    #[test]
    fn cancellation_is_before_submission_and_does_not_affect_other_requests() {
        use crate::interaction::{RequestRelation as R, TransportPhase as P};
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let session = target(&store, 7, 100);
        let (a, _) = store
            .interaction_admit(&input(1, &[session.id]), session.key, R::New)
            .unwrap();
        let (b, _) = store
            .interaction_admit(&input(2, &[session.id]), session.key, R::New)
            .unwrap();
        assert!(!store.interaction_cancel_unsent(&a.id, 200).unwrap());
        assert!(store.interaction_cancel_unsent(&a.id, 100).unwrap());
        let execution = local(&store, &session);
        store
            .interaction_transport(&b.id, 100, execution, P::Submitting, None)
            .unwrap();
        assert!(!store.interaction_cancel_unsent(&b.id, 100).unwrap());
        assert_eq!(
            store
                .interaction_instruction(&a.id, 100)
                .unwrap()
                .unwrap()
                .phase,
            P::Cancelled
        );
        assert_eq!(
            store
                .interaction_instruction(&b.id, 100)
                .unwrap()
                .unwrap()
                .phase,
            P::Submitting
        );
    }
    #[test]
    fn nullable_origin_migration_preserves_existing_sources_and_dependencies() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let worker = target(&store, 7, 100);
        let source = input(20, &[worker.id]);
        let (instruction, _) = store
            .interaction_admit(
                &source,
                worker.key,
                crate::interaction::RequestRelation::New,
            )
            .unwrap();
        let original = serde_json::to_string(&source).unwrap();
        {
            let conn = store.conn.lock().unwrap();
            let schema:String=conn.query_row("SELECT sql FROM sqlite_master WHERE type='table' AND name='interaction_sources'",[],|r|r.get(0)).unwrap();
            let old = schema
                .replacen("interaction_sources(", "interaction_sources_old(", 1)
                .replace(
                    "origin_message INTEGER,",
                    "origin_message INTEGER NOT NULL,",
                );
            // Reconstruct the schema before these triggers and derived views
            // referenced interaction_sources.
            conn.execute_batch(
                "DROP VIEW IF EXISTS visible_portable_report_requests;
                DROP VIEW IF EXISTS visible_portable_handoff_inputs;
                DROP TRIGGER IF EXISTS native_request_binding_retired;
                DROP TRIGGER IF EXISTS native_request_entry_deleted;
                DROP TRIGGER IF EXISTS native_request_grant_retired;",
            )
            .unwrap();
            conn.pragma_update(None, "foreign_keys", false).unwrap();
            conn.execute_batch(&format!("BEGIN IMMEDIATE; {old}; INSERT INTO interaction_sources_old SELECT * FROM interaction_sources; DROP TABLE interaction_sources; ALTER TABLE interaction_sources_old RENAME TO interaction_sources; CREATE INDEX interaction_sources_reply ON interaction_sources(human_id,origin_chat,origin_thread,origin_message); COMMIT;")).unwrap();
            conn.pragma_update(None, "foreign_keys", true).unwrap();
            assert!(conn.query_row("SELECT [notnull] FROM pragma_table_info('interaction_sources') WHERE name='origin_message'",[],|r|r.get::<_,bool>(0)).unwrap());
        }
        drop(store);
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        assert_eq!(
            store.interaction_source(&instruction.id, 100).unwrap(),
            source
        );
        let conn = store.conn.lock().unwrap();
        assert_eq!(
            conn.query_row("SELECT doc FROM interaction_sources", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            original
        );
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM interaction_requests WHERE input_id=?1",
                [instruction.input_id],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            0
        );
        assert!(!conn.query_row("SELECT [notnull] FROM pragma_table_info('interaction_sources') WHERE name='origin_message'",[],|r|r.get::<_,bool>(0)).unwrap());
        assert!(
            conn.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, bool>(0))
                .unwrap()
        );
    }
}
