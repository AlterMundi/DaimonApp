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

pub(super) fn transport_on(
    tx: &Connection,
    id: &str,
    human: i64,
    local_turn: i64,
    phase: crate::interaction::TransportPhase,
    native_turn: Option<&str>,
) -> Result<crate::interaction::Instruction> {
    use crate::interaction::{Instruction, TransportPhase as P};
    let (doc,old):(String,String)=tx.query_row("SELECT i.doc,i.phase FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id WHERE i.id=?1 AND s.human_id=?2",params![id,human],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let mut instruction: Instruction = serde_json::from_str(&doc)?;
    let old = P::try_from(old.as_str())?;
    let valid = old == phase
        || matches!(
            (old, phase),
            (
                P::Queued,
                P::Submitting | P::Steering | P::Cancelled | P::RetainedUnsent
            ) | (
                P::Submitting | P::Steering,
                P::Accepted | P::Rejected | P::Uncertain | P::Cancelled
            ) | (P::Uncertain, P::Accepted | P::Rejected)
        );
    if !valid {
        return Err(anyhow!(
            "Interaction transport cannot skip admission or replay uncertainty"
        ));
    }
    let binding: Option<(i64, i64, Option<String>)> = tx
        .query_row(
            "SELECT session_id,from_user_id,native_thread_id FROM turns WHERE id=?",
            [local_turn],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let (session, owner, native) = binding.context("Interaction execution missing")?;
    if session != instruction.target_session
        || owner != human
        || instruction
            .local_turn
            .is_some_and(|previous| previous != local_turn)
    {
        return Err(anyhow!("Interaction execution ownership changed"));
    }
    if matches!(phase, P::Submitting | P::Steering) {
        let allowed:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id WHERE s.id=?1 AND u.tg_user_id=?2 AND u.allowed=1)",params![session,human],|r|r.get(0))?;
        if !allowed {
            return Err(anyhow!("Interaction execution is no longer admitted"));
        }
    }
    if phase == P::Accepted && (native.is_none() || native_turn.is_none_or(str::is_empty)) {
        return Err(anyhow!(
            "Native acceptance requires exact thread and turn evidence"
        ));
    }
    if old == P::Accepted
        && (instruction.native_thread != native
            || instruction.native_turn.as_deref() != native_turn)
    {
        return Err(anyhow!("Accepted interaction execution is immutable"));
    }
    instruction.phase = phase;
    instruction.local_turn = Some(local_turn);
    if phase == P::Accepted
        && instruction
            .codex_successor_reservation
            .as_ref()
            .is_some_and(|reservation| {
                reservation.creation_turn != Some(local_turn)
                    || reservation.candidate_native.as_deref() != native.as_deref()
            })
    {
        instruction.codex_successor_reservation = None;
    }
    if native.is_some() {
        instruction.native_thread = native;
    }
    if let Some(turn) = native_turn {
        instruction.native_turn = Some(turn.to_owned());
    }
    tx.execute(
        "UPDATE interaction_instructions SET phase=?2,doc=?3 WHERE id=?1",
        params![id, phase.as_str(), serde_json::to_string(&instruction)?],
    )?;
    if phase == P::Accepted {
        super::topic_publications::accepted_on(tx, &instruction)?;
    }
    if old != phase {
        let outcome = match phase {
            P::Rejected => Some("failed"),
            P::Uncertain => Some("uncertain"),
            P::Cancelled => Some("canceled"),
            _ => None,
        };
        if let Some(state) = outcome {
            super::topic_publications::handoff_outcome_on(tx, &instruction, state)?;
        }
    }
    Ok(instruction)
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

pub(super) fn routed_native_allowed_on(
    conn: &Connection,
    local: i64,
    native: &str,
) -> Result<bool> {
    let root: Option<String> = conn
        .query_row(
            "SELECT value FROM bot_state WHERE key=?1",
            [format!("execution_root:{local}")],
            |row| row.get(0),
        )
        .optional()?;
    let Some(raw) = root else {
        return Ok(true);
    };
    let Some(id) = serde_json::from_str::<Option<String>>(&raw)? else {
        return Ok(true);
    };
    let raw: String = conn.query_row(
        "SELECT doc FROM interaction_instructions WHERE id=?1 AND phase='queued'",
        [&id],
        |row| row.get(0),
    )?;
    target_execution_matches_on(conn, &serde_json::from_str(&raw)?, Some(native))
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

#[derive(Clone, Copy)]
pub(super) enum TelegramRecovery {
    HumanUpdate(i64),
    OwnerSocket,
}

pub(super) fn recover_on(
    conn: &Connection,
    id: &str,
    human: i64,
    instance: &str,
    paired: bool,
    telegram_recovery: Option<TelegramRecovery>,
) -> Result<bool> {
    use crate::interaction::{Instruction, TransportPhase};
    let owner_recovery = matches!(telegram_recovery, Some(TelegramRecovery::OwnerSocket));
    let row: Option<(String, String)> = conn.query_row(
        "SELECT i.doc,i.phase FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id
         JOIN sessions t ON t.id=i.session_id JOIN users u ON u.tg_user_id=t.creator_user_id
         WHERE i.id=?1 AND s.human_id=?2 AND u.tg_user_id=?2 AND u.allowed=1
         AND (NOT ?3 OR t.busy=0 OR i.phase='retained_unsent')
         AND (i.phase='retained_unsent' OR (?3 AND i.phase='queued'))
         AND json_type(i.doc,'$.late_context') IS NULL",
        params![id,human,owner_recovery],|r|Ok((r.get(0)?,r.get(1)?)),
    ).optional()?;
    let Some((doc, phase)) = row else {
        return Ok(false);
    };
    let mut instruction: Instruction = serde_json::from_str(&doc)?;
    if !target_execution_allowed_on(conn, &instruction)? {
        return Ok(false);
    }
    let mut epoch = None;
    if instruction
        .target_execution
        .as_ref()
        .is_some_and(|binding| binding.harness.is_portable())
    {
        let source = super::routing::source_on(conn, id, human)?;
        if source.update_id.is_some() {
            match telegram_recovery {
                Some(TelegramRecovery::HumanUpdate(update)) => {
                    let command: Option<String> = conn.query_row(
                        "SELECT json_extract(payload_json,'$.message.text') FROM incoming_updates
                         WHERE update_id=?1 AND instance_id=?2 AND status='processing'
                         AND json_extract(payload_json,'$.direct_human_text')=1
                         AND json_extract(payload_json,'$.message.from.id')=?3",
                        params![update, instance, human], |row| row.get(0),
                    ).optional()?;
                    if !command.as_deref().is_some_and(|text| {
                        text.split_whitespace().eq(["/interaction", "retry", id])
                    }) {
                        return Ok(false);
                    }
                }
                Some(TelegramRecovery::OwnerSocket) => {
                    let unsent_preparation: bool = conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM turns t
                         JOIN interaction_instructions i ON i.session_id=t.session_id
                         WHERE t.id=?1 AND i.id=?2 AND i.phase='retained_unsent'
                           AND t.from_user_id=?3 AND t.status='failed' AND t.execution_harness='claude'
                           AND ((t.native_thread_id IS NULL AND t.resident_attempt IS NULL)
                           OR json_extract(i.doc,'$.console_unreleased_attempt')=t.resident_attempt))",
                        params![instruction.local_turn, id, human],
                        |row| row.get(0),
                    )?;
                    // A retained input alone cannot authorize a replay across
                    // the provider exposure boundary.
                    if source.origin.chat_id != instruction.target.chat_id
                        || source.origin.thread_id != instruction.target.thread_id
                        || (instruction.local_turn.is_some() && !unsent_preparation)
                        || instruction.native_turn.is_some()
                        || instruction.native_muse_command_id.is_some()
                        || instruction.native_input_accepted
                        || conn.query_row(
                            "SELECT EXISTS(SELECT 1 FROM native_input_receipts WHERE update_id=?1)",
                            [source.update_id],
                            |row| row.get::<_, bool>(0),
                        )?
                    {
                        return Ok(false);
                    }
                    // A definite steering rejection clears both turn IDs
                    // but can retain the preceding session. Pin that writer.
                    if instruction
                        .target_execution
                        .as_ref()
                        .is_some_and(|binding| binding.harness == crate::execution::Harness::Claude)
                    {
                        let rejected = super::routed_portable::claude_rejected_before_work("p");
                        let previous: Option<String> = conn
                            .query_row(
                                &format!("SELECT t.native_thread_id FROM turns t
                             JOIN sessions s ON s.id=t.session_id
                             JOIN conversation_entry_generations g ON g.session_id=t.session_id
                             WHERE t.id=(SELECT MAX(p.id) FROM turns p WHERE p.session_id=?1 AND p.native_thread_id IS NOT NULL
                               AND NOT (p.status='failed' AND p.execution_harness='claude' AND {rejected}
                                 AND EXISTS(SELECT 1 FROM turns previous
                                   WHERE previous.id<p.id AND previous.status='completed'
                                     AND previous.session_id=p.session_id AND previous.from_user_id=p.from_user_id
                                     AND previous.execution_harness='claude'
                                     AND previous.execution_generation=p.execution_generation
                                     AND previous.execution_native_scope=p.execution_native_scope
                                     AND previous.native_thread_id=p.native_thread_id))
                               AND NOT EXISTS(SELECT 1 FROM bot_state WHERE key='claude_console_unreleased:'||p.id
                                  AND value=json_quote(p.resident_attempt)))
                               AND t.from_user_id=?2 AND t.execution_harness='claude'
                               AND t.execution_generation=g.generation
                               AND t.native_thread_id IS NOT NULL
                               AND ((s.busy=0 AND (t.status='completed' OR (t.status='failed' AND EXISTS(
                                 SELECT 1 FROM interaction_instructions root
                                 WHERE root.session_id=t.session_id
                                 AND json_extract(root.doc,'$.local_turn')=t.id
                                 AND json_extract(root.doc,'$.native_thread')=t.native_thread_id
                                 AND ((root.phase='cancelled' AND json_extract(root.doc,'$.native_interrupt_confirmed')=1)
                                   OR (root.phase='uncertain'
                                      AND json_extract(root.doc,'$.native_claude_sdk_abort_observed.native')=t.native_thread_id
                                      AND json_extract(root.doc,'$.native_claude_sdk_abort_observed.turn')=t.id)
                                   OR (root.phase='uncertain'
                                      AND json_extract(root.doc,'$.native_claude_collector_abort_boundary.native')=t.native_thread_id
                                      AND json_extract(root.doc,'$.native_claude_collector_abort_boundary.turn')=t.id)
                                   OR (root.phase='uncertain'
                                      AND json_extract(root.doc,'$.native_claude_quota_resume_observed.native')=t.native_thread_id
                                      AND json_extract(root.doc,'$.native_claude_quota_resume_observed.turn')=t.id))))))
                                OR (s.busy=1 AND t.status='running' AND t.resident_attempt IS NOT NULL
                                    AND EXISTS(SELECT 1 FROM interaction_instructions root
                                      JOIN bot_state b ON b.key='execution_root:'||t.id
                                        AND b.value=json_quote(root.id)
                                      WHERE root.session_id=s.id AND root.phase='submitting'
                                        AND json_extract(root.doc,'$.local_turn')=t.id
                                        AND json_extract(root.doc,'$.native_thread')=t.native_thread_id
                                        AND json_extract(root.doc,'$.native_input_accepted')=1)))

                               AND t.id>COALESCE((SELECT max(r.predecessor_turn) FROM claude_native_renewals r
                                 WHERE r.session_id=t.session_id AND r.generation=g.generation),0)
                               AND EXISTS(SELECT 1 FROM interaction_instructions i
                                 WHERE i.session_id=t.session_id
                                 AND json_extract(i.doc,'$.local_turn')=t.id
                                 AND json_extract(i.doc,'$.native_thread')=t.native_thread_id
                                 AND (i.phase='accepted'
                                    OR (t.status='running' AND i.phase='submitting'
                                        AND json_extract(i.doc,'$.native_input_accepted')=1)
                                    OR (i.phase='cancelled' AND json_extract(i.doc,'$.native_interrupt_confirmed')=1)
                                    OR (i.phase='uncertain'
                                      AND json_extract(i.doc,'$.native_input_accepted')=1
                                      AND json_extract(i.doc,'$.native_claude_sdk_abort_observed.native')=t.native_thread_id
                                      AND json_extract(i.doc,'$.native_claude_sdk_abort_observed.turn')=t.id)
                                    OR (i.phase='uncertain'
                                      AND json_extract(i.doc,'$.native_claude_collector_abort_boundary.native')=t.native_thread_id
                                      AND json_extract(i.doc,'$.native_claude_collector_abort_boundary.turn')=t.id)
                                   OR (i.phase='uncertain'
                                      AND json_extract(i.doc,'$.native_claude_quota_resume_observed.native')=t.native_thread_id
                                      AND json_extract(i.doc,'$.native_claude_quota_resume_observed.turn')=t.id)))"),
                                params![instruction.target_session, human],
                                |row| row.get(0),
                            )
                            .optional()?;
                        if unsent_preparation && previous.is_none() {
                            // An unsent first Claude preparation can be retried
                            // after fixing the worker, even if this topic has
                            // prior native turns on a different harness.
                            let has_claude_attempt: bool = conn.query_row(
                                "SELECT EXISTS(
                                   SELECT 1 FROM turns t JOIN conversation_entry_generations g
                                     ON g.session_id=t.session_id AND g.generation=t.execution_generation
                                   WHERE t.session_id=?1 AND t.execution_harness='claude'
                                     AND t.id>COALESCE((SELECT max(r.predecessor_turn) FROM claude_native_renewals r
                                       WHERE r.session_id=t.session_id AND r.generation=g.generation),0)
                                     AND (t.native_thread_id IS NOT NULL OR t.resident_attempt IS NOT NULL
                                          OR t.status='running')
                                     AND NOT EXISTS(SELECT 1 FROM bot_state WHERE key='claude_console_unreleased:'||t.id
                                       AND value=json_quote(t.resident_attempt))
                                 )",
                                [instruction.target_session],
                                |row| row.get(0),
                            )?;
                            if has_claude_attempt {
                                return Ok(false);
                            }
                        }
                        if instruction
                            .native_thread
                            .as_ref()
                            .is_some_and(|native| previous.as_ref() != Some(native))
                            || instruction
                                .recovered_claude_session
                                .as_ref()
                                .is_some_and(|native| previous.as_ref() != Some(native))
                        {
                            return Ok(false);
                        }
                        instruction.recovered_claude_session = previous;
                    } else if instruction.native_thread.is_some() {
                        return Ok(false);
                    }
                    if phase == "queued" && instruction.recovered_claude_session.is_none() {
                        return Ok(false);
                    }
                }
                None => return Ok(false),
            }
            epoch =
                super::routed_portable::telegram_original_epoch(conn, &source, instruction.target)?;
            if epoch.as_deref()
                != Some(super::stopping::admission_epoch_on(conn, instruction.target)?.as_str())
                || super::stopping::fenced_on(conn, instruction.target)?
                || super::maintenance_writer_held_on(conn, instruction.target)?
            {
                return Ok(false);
            }
        } else if !paired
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
    if matches!(telegram_recovery, Some(TelegramRecovery::OwnerSocket)) {
        if epoch.is_none() {
            return Ok(false);
        }
        conn.execute(
            "INSERT INTO audit_log(actor_user_id,action,details_json,created_at)
             VALUES(?1,'telegram_original_owner_recovery',?2,?3)",
            params![
                human,
                serde_json::json!({"instruction": id, "target": instruction.target}).to_string(),
                now_string()
            ],
        )?;
    }
    instruction.phase = TransportPhase::Queued;
    instruction.local_turn = None;
    instruction.native_turn = None;
    instruction.context_unavailable = false;
    instruction.admission_epoch = epoch;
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
    pub(super) fn init_interaction(&self, recover_resident: bool) -> Result<()> {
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
        super::routed_portable::recover_on(&tx, &self.instance_id, recover_resident)?;
        super::portable_rollout::preserve_restart_queue_on(
            &tx,
            &self.instance_id,
            recover_resident,
        )?;
        super::rollout_continuation::mark_restart_cuts_on(
            &tx,
            &self.instance_id,
            recover_resident,
        )?;
        tx.execute(
            "UPDATE interaction_instructions SET phase=CASE WHEN phase='queued' THEN 'retained_unsent' ELSE 'uncertain' END WHERE instance_id!=?1 AND phase IN ('queued','submitting','steering')
               AND (NOT ?2 OR NOT EXISTS(SELECT 1 FROM turns t
                    WHERE t.id=json_extract(interaction_instructions.doc,'$.local_turn')
                      AND t.status='running' AND t.resident_attempt IS NOT NULL))",
            params![&self.instance_id, recover_resident],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The paired owner can steer an internal turn in their own topic. Freeze
    /// its audience before accepting the steer, including before the first draft.
    pub(crate) fn human_steer_allowed(
        &self,
        local: i64,
        key: SessionKey,
        human: i64,
        attributed_root: bool,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let private: bool = tx.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM turns t WHERE t.id=?1 AND ({}))",
                super::presentation::ONLY_INTERNAL_HANDOFF
            ),
            [local],
            |row| row.get(0),
        )?;
        if !attributed_root && !private {
            return Ok(true);
        }
        let selected = tx.execute(
            "UPDATE turns AS t SET private_handoff=1
             WHERE t.id=?1 AND t.status='running' AND t.from_user_id=?4
             -- A live reply to an earlier steer (claude-correction item) is not
             -- the turn's final answer: the turn keeps running and the next
             -- human original still enters it (2026-12-10).
             AND NOT EXISTS (
                SELECT 1 FROM interaction_native_messages m
                WHERE m.local_turn=t.id AND m.phase='final_answer'
                  AND m.item_id NOT LIKE 'claude-correction:%'
             )
             AND EXISTS (
                SELECT 1 FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
                WHERE s.id=t.session_id AND s.chat_id=?2 AND s.thread_id=?3
                  AND s.creator_user_id=?4 AND u.allowed=1
             )
             AND (EXISTS (
                SELECT 1 FROM interaction_instructions i
                JOIN interaction_sources src ON src.id=i.input_id
                JOIN interaction_session_authors author ON author.input_id=src.id
                JOIN interaction_session_requests req
                  ON req.id=json_extract(author.doc,'$.local_request')
                WHERE i.session_id=t.session_id AND json_extract(i.doc,'$.local_turn')=t.id
                  AND src.human_id=?4 AND req.human_id=?4
                  AND json_extract(author.doc,'$.authorized_human')=?4
                  AND (
                    (json_extract(author.doc,'$.kind')='session_request'
                        AND req.target_instruction=i.id)
                    OR (json_extract(author.doc,'$.kind')='session_result'
                        AND req.caller_chat=?2 AND req.caller_topic=?3)
                  )
             ) OR EXISTS (
                SELECT 1 FROM interaction_instructions i
                JOIN interaction_sources src ON src.id=i.input_id
                JOIN interaction_session_authors author ON author.input_id=src.id
                JOIN interaction_instructions prior
                  ON prior.id=json_extract(author.doc,'$.original_instruction') AND prior.session_id=i.session_id
                WHERE t.execution_harness='claude' AND i.session_id=t.session_id
                  AND i.phase='submitting' AND json_extract(i.doc,'$.local_turn')=t.id
                  AND src.channel='local-quota-recovery' AND src.human_id=?4
                  AND json_extract(author.doc,'$.kind')='quota_recovery'
                  AND json_extract(author.doc,'$.authorized_human')=?4
                  AND json_extract(author.doc,'$.pinned_native_session')=t.native_thread_id
                  AND json_extract(prior.doc,'$.quota_recovery.claim')=i.id
             ) OR EXISTS (
                -- Any other root of this human's own topic (a goal round, a
                -- return, a late packet, an encargo): the paired human's
                -- original enters it at the next native boundary.
                SELECT 1 FROM interaction_instructions i
                JOIN interaction_sources src ON src.id=i.input_id
                LEFT JOIN interaction_session_authors author ON author.input_id=src.id
                WHERE i.session_id=t.session_id AND json_extract(i.doc,'$.local_turn')=t.id
                  AND src.human_id=?4
                  AND (author.input_id IS NULL
                    OR json_extract(author.doc,'$.authorized_human')=?4
                    -- Asked by a conversation of the new engine on its own:
                    -- it names no human, and the source says whose topic.
                    OR json_type(author.doc,'$.asked_by') IS NOT NULL)
             ))",
            params![local, key.chat_id, key.thread_id, human],
        )?;
        tx.commit()?;
        Ok(selected == 1)
    }

    /// Keep an attributed-only execution private once native output starts.
    /// A later human steer cannot grant access to its cumulative drafts.
    pub fn freeze_private_handoff(&self, local: i64, thread: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            &format!(
                "UPDATE turns AS t SET private_handoff=1 WHERE t.id=?1
                AND t.native_thread_id=?2 AND t.private_handoff=0 AND ({})",
                super::presentation::ONLY_INTERNAL_HANDOFF
            ),
            params![local, thread],
        )?;
        Ok(())
    }

    /// Preserve one immutable canonical item before any text-only presentation.
    /// Exact repeated observations are harmless; conflicting reuse is an error.
    #[allow(clippy::too_many_arguments)]
    pub fn record_native_message(
        &self,
        local_turn: i64,
        thread: &str,
        turn: &str,
        item: &str,
        phase: Option<&str>,
        text: &str,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let inserted = record_native_message_on(&tx, local_turn, thread, turn, item, phase, text)?;
        tx.commit()?;
        Ok(inserted)
    }
    /// Admit one source once and retain its immutable authorized return route.
    /// This does not submit native input or claim that a worker received it.
    pub fn interaction_admit(
        &self,
        source: &crate::interaction::SourceInput,
        target: SessionKey,
        relation: crate::interaction::RequestRelation,
    ) -> Result<(crate::interaction::Instruction, bool)> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let result = admit_on(&tx, source, target, relation, &self.instance_id)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn interaction_admit_portable_topic(
        &self,
        source: &crate::interaction::SourceInput,
        target: SessionKey,
        route: crate::interaction::ForegroundAdmission<'_>,
        album_generation: Option<&str>,
    ) -> Result<(crate::interaction::Instruction, bool)> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        if let Some(generation) = album_generation {
            anyhow::ensure!(
                tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sessions s
                     JOIN conversation_entry_generations g ON g.session_id=s.id
                     WHERE s.chat_id=?1 AND s.thread_id=?2 AND g.generation=?3)",
                    params![target.chat_id, target.thread_id, generation],
                    |row| row.get::<_, bool>(0),
                )?,
                "Topic generation changed during Telegram album collection"
            );
        }
        let result = admit_selected_on(
            &tx,
            source,
            target,
            crate::interaction::RequestRelation::New,
            &self.instance_id,
            None,
            Some(route),
        )?;
        if result.1 {
            // Once the canonical instruction exists, Telegram dispatch has
            // finished. A restart must consult the instruction's own phase.
            let update = source.update_id.context("Missing Telegram original")?;
            anyhow::ensure!(
                tx.execute(
                    "UPDATE incoming_updates SET status='handled',updated_at=?2
                     WHERE update_id=?1 AND instance_id=?3 AND status='processing'",
                    params![update, now_string(), self.instance_id],
                )? == 1,
                "Portable topic no longer owns this Telegram dispatch"
            );
            for member in &source.telegram_album_members {
                anyhow::ensure!(
                    tx.execute(
                        "UPDATE incoming_updates SET status='handled',updated_at=?2
                         WHERE update_id=?1 AND instance_id=?3 AND status='received' AND turn_id IS NULL",
                        params![member, now_string(), self.instance_id],
                    )? == 1,
                    "Portable topic no longer owns an album member"
                );
            }
        }
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn interaction_target_execution_allowed(
        &self,
        input: &crate::interaction::Instruction,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        target_execution_allowed_on(&conn, input)
    }

    pub fn interaction_instruction(
        &self,
        id: &str,
        human: i64,
    ) -> Result<Option<crate::interaction::Instruction>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        instruction_on(&conn, id, human)
    }

    /// Reuse an immutable accepted routed execution when its exact physical
    /// writer is collected by a successor. Never migrate or re-accept input.
    pub fn interaction_attachment_execution(
        &self,
        key: SessionKey,
        human: i64,
        native: &str,
        physical: &str,
    ) -> Result<Option<(i64, Option<String>)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query=conn.prepare("SELECT DISTINCT t.id, t.execution_harness='codex'
             AND (t.execution_generation IS NULL OR t.execution_generation=g.generation)
            FROM interaction_instructions i
            JOIN interaction_sources o ON o.id=i.input_id
            JOIN sessions s ON s.id=i.session_id
            JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn') AND t.session_id=s.id
            JOIN users u ON u.tg_user_id=s.creator_user_id
            JOIN conversation_entry_generations g ON g.session_id=s.id
            WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1
            AND o.human_id=?3 AND t.from_user_id=?3 AND t.native_thread_id=?4
            AND s.codex_thread_id=?4 AND s.force_fresh_thread=0 AND i.phase='accepted'
            AND json_extract(i.doc,'$.native_thread')=?4 AND json_extract(i.doc,'$.native_turn')=?5")?;
        let ids = query
            .query_map(
                params![key.chat_id, key.thread_id, human, native, physical],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)),
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        if ids.len() > 1 || ids.iter().any(|(_, current)| !current) {
            return Err(anyhow!(
                "Native writer has stale or ambiguous retained local executions"
            ));
        }
        let Some((local, _)) = ids.first().copied() else {
            return Ok(None);
        };
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM bot_state WHERE key=?1",
                [format!("execution_root:{local}")],
                |r| r.get(0),
            )
            .optional()?;
        let root:Option<String>=serde_json::from_str(&raw.context("Original execution presentation mode unavailable; inspect retained result without replay")?)?;
        if let Some(root) = &root {
            let valid:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM interaction_instructions i JOIN interaction_sources o ON o.id=i.input_id WHERE i.id=?1 AND i.phase='accepted' AND o.human_id=?2 AND json_extract(i.doc,'$.local_turn')=?3)",params![root,human,local],|r|r.get(0))?;
            if !valid {
                return Err(anyhow!("Original routed execution root changed"));
            }
        }
        Ok(Some((local, root)))
    }

    /// Instructions associated with this actual owner execution, including
    /// routed input attached after a native goal/merge/Nexus launch.
    pub fn interaction_turn_inputs(
        &self,
        local: i64,
        human: i64,
    ) -> Result<Vec<crate::interaction::Instruction>> {
        self.turn_inputs(local, human, false)
    }

    pub(super) fn turn_inputs(
        &self,
        local: i64,
        human: i64,
        include_direct_parents: bool,
    ) -> Result<Vec<crate::interaction::Instruction>> {
        let mut ids = {
            let conn = self.conn.lock().expect("store mutex poisoned");
            let mut stmt = conn.prepare("SELECT i.id FROM interaction_instructions i
                JOIN interaction_sources s ON s.id=i.input_id JOIN turns t ON t.session_id=i.session_id
                WHERE t.id=?1 AND t.from_user_id=?2 AND s.human_id=?2
                AND json_extract(i.doc,'$.local_turn')=?1
                AND (?3 OR NOT EXISTS(SELECT 1 FROM interaction_direct_parents p WHERE p.instruction=i.id))
                ORDER BY i.sequence DESC LIMIT 256")?;
            stmt.query_map(params![local, human, include_direct_parents], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        ids.reverse();
        ids.into_iter()
            .map(|id| {
                self.interaction_instruction(&id, human)?
                    .context("Execution instruction missing")
            })
            .collect()
    }

    #[cfg(test)]
    pub fn interaction_for_update(
        &self,
        update: i64,
        target: SessionKey,
        human: i64,
    ) -> Result<Option<crate::interaction::Instruction>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let id:Option<String>=conn.query_row("SELECT i.id FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id JOIN sessions t ON t.id=i.session_id WHERE s.update_id=?1 AND t.chat_id=?2 AND t.thread_id=?3 AND s.human_id=?4",params![update,target.chat_id,target.thread_id,human],|r|r.get(0)).optional()?;
        drop(conn);
        id.map(|id| self.interaction_instruction(&id, human))
            .transpose()
            .map(Option::flatten)
    }

    /// Reply lookup is scoped to an actual source message and its original human.
    pub fn interaction_reply(
        &self,
        route: &crate::interaction::ReturnRoute,
        human: i64,
    ) -> Result<Vec<crate::interaction::Instruction>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt=conn.prepare("SELECT i.id FROM interaction_sources s JOIN interaction_instructions i ON i.input_id=s.id WHERE s.human_id=?1 AND s.origin_chat=?2 AND s.origin_thread=?3 AND s.origin_message=?4 ORDER BY s.created_at DESC,i.sequence DESC LIMIT 64")?;
        let ids = stmt
            .query_map(
                params![human, route.chat_id, route.thread_id, route.message_id],
                |r| r.get::<_, String>(0),
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        drop(conn);
        ids.iter()
            .map(|id| {
                self.interaction_instruction(id, human)?
                    .context("Interaction reply ownership changed")
            })
            .collect()
    }

    /// Link transport evidence to the actual existing owner execution. A terminal
    /// native turn never converts outstanding application requests into answers.
    pub fn interaction_transport(
        &self,
        id: &str,
        human: i64,
        local_turn: i64,
        phase: crate::interaction::TransportPhase,
        native_turn: Option<&str>,
    ) -> Result<crate::interaction::Instruction> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let instruction = transport_on(&tx, id, human, local_turn, phase, native_turn)?;
        tx.commit()?;
        Ok(instruction)
    }

    /// Withdraw only input that cannot have crossed the native submission fence.
    pub fn interaction_cancel_unsent(&self, id: &str, human: i64) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let cancelled = cancel_unsent_on(&tx, id, human)?;
        tx.commit()?;
        Ok(cancelled)
    }

    /// This engine took back from the flag journal what
    /// [`Self::interaction_journaled_for_new_core`] had settled: it is queued
    /// again. Whether it was so settled.
    pub(crate) fn interaction_back_from_journal(&self, id: &str) -> Result<bool> {
        use crate::interaction::{Instruction, TransportPhase};
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let row: Option<String> = tx
            .query_row(
                "SELECT doc FROM interaction_instructions WHERE id=?1 AND phase='cancelled'",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(doc) = row else {
            return Ok(false);
        };
        let mut instruction: Instruction = serde_json::from_str(&doc)?;
        if instruction.new_core_journal.take().is_none() {
            return Ok(false);
        }
        instruction.phase = TransportPhase::Queued;
        tx.execute(
            "UPDATE interaction_instructions SET phase='queued',doc=?2 WHERE id=?1",
            params![id, serde_json::to_string(&instruction)?],
        )?;
        tx.commit()?;
        Ok(true)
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
            "An original this engine exposed is not settled by a journal item"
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

    pub fn interaction_recover(
        &self,
        id: &str,
        human: i64,
        telegram_update: Option<i64>,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let changed = recover_on(
            &tx,
            id,
            human,
            &self.instance_id,
            false,
            telegram_update.map(TelegramRecovery::HumanUpdate),
        )?;
        tx.commit()?;
        Ok(changed)
    }

    pub(crate) fn recover_legacy_forward(
        &self,
        human: i64,
        key: SessionKey,
        update_id: i64,
        message_id: i64,
        expected_native: Uuid,
        worker: &crate::interaction::MatrixDestination,
    ) -> Result<(crate::interaction::Instruction, bool)> {
        use crate::interaction::{ForegroundEngine, RequestRelation, ReturnRoute, SourceInput};

        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (raw, bot, previous): (String, i64, Option<String>) = tx.query_row(
            "SELECT i.payload_json,json_extract(b.value,'$.id'),i.legacy_forward_context_json
             FROM incoming_updates i JOIN bot_state b ON b.key='telegram_identity'
             WHERE i.update_id=?1 AND i.status='handled' AND i.turn_id IS NULL
                AND i.topic_creation_id IS NULL AND i.forwarded_origin_json IS NULL
                AND i.media_group_id IS NULL
                AND NOT EXISTS(SELECT 1 FROM native_input_receipts n WHERE n.update_id=i.update_id)",
            [update_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional()?.context("No exact unsubmitted legacy Telegram update")?;
        let retained = crate::telegram::Update::from_journal(&raw, None)?;
        let message = retained
            .message
            .filter(|message| {
                message.chat.id == key.chat_id
                    && message.message_thread_id == Some(key.thread_id)
                    && message.message_id == message_id
                    && !message.has_own_attachment()
                    && message
                        .from
                        .as_ref()
                        .is_some_and(|author| author.id == human && !author.is_bot)
            })
            .context("Retained Telegram message does not match the owner and topic")?;
        let text = message
            .text
            .filter(|text| !text.trim().is_empty() && text.len() <= 12 * 1024)
            .context("Legacy recovery needs complete retained text")?;
        anyhow::ensure!(
            retained.update_id == update_id
                && !retained.direct_human_text
                && !retained.direct_human_attachment
                && retained.forwarded_origin.is_none(),
            "The input was not a legacy context-only message"
        );
        let native = expected_native.to_string();
        let source_channel = format!("telegram:{bot}");
        if previous.is_some() {
            let id: String = tx
                .query_row(
                    "SELECT i.id FROM interaction_instructions i
                 JOIN interaction_sources x ON x.id=i.input_id
                 JOIN sessions s ON s.id=i.session_id
                 WHERE x.channel=?1 AND x.update_id=?2 AND x.human_id=?3
                   AND s.chat_id=?4 AND s.thread_id=?5
                   AND json_extract(i.doc,'$.recovered_claude_session')=?6",
                    params![
                        source_channel,
                        update_id,
                        human,
                        key.chat_id,
                        key.thread_id,
                        native
                    ],
                    |row| row.get(0),
                )
                .optional()?
                .context("Legacy recovery already selected a different binding")?;
            let retained =
                instruction_on(&tx, &id, human)?.context("Recovery receipt unavailable")?;
            return Ok((retained, false));
        }
        let session: i64 = tx.query_row(
            "SELECT s.id FROM sessions s JOIN users u ON u.allowed=1 AND u.tg_user_id=s.creator_user_id
             JOIN conversation_entry_generations g ON g.session_id=s.id
             JOIN turns t ON t.id=(SELECT max(p.id) FROM turns p
                WHERE p.session_id=s.id AND p.execution_generation=g.generation
                  AND p.execution_harness='claude' AND p.native_thread_id IS NOT NULL)
             WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3
               AND t.native_thread_id=?4 AND t.status='completed'
               AND t.id>coalesce((SELECT max(r.predecessor_turn) FROM claude_native_renewals r
                     WHERE r.session_id=s.id AND r.generation=g.generation),0)
               AND EXISTS(SELECT 1 FROM interaction_instructions accepted
                   WHERE accepted.session_id=s.id AND accepted.phase='accepted'
                     AND json_extract(accepted.doc,'$.local_turn')=t.id
                     AND json_extract(accepted.doc,'$.native_input_accepted')=1)
               AND NOT EXISTS(SELECT 1 FROM interaction_sources WHERE update_id=?5)",
            params![key.chat_id,key.thread_id,human,native,update_id],
            |row| row.get(0),
        ).optional()?.context("The topic's latest confirmed Claude binding changed or this update was already admitted")?;
        anyhow::ensure!(
            !super::stopping::fenced_on(&tx, key)? && !super::maintenance_writer_held_on(&tx, key)?,
            "The topic writer is held"
        );
        let origin = serde_json::json!({
            "type":"legacy_recovered",
            "author":"unverified",
            "message_id":message_id,
            "meaning":"Earlier text selected for context from the original ingress journal."
        });
        tx.execute(
            "UPDATE incoming_updates SET legacy_forward_context_json=?2 WHERE update_id=?1",
            params![update_id, origin.to_string()],
        )?;
        let source = SourceInput {
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
            channel: source_channel,
            event_id: update_id.to_string(),
            update_id: Some(update_id),
            human_id: human,
            target_sessions: vec![session],
            origin: ReturnRoute {
                chat_id: key.chat_id,
                thread_id: key.thread_id,
                message_id: Some(message_id),
            },
            text,
        };
        let (mut instruction, fresh) = admit_selected_on(
            &tx,
            &source,
            key,
            RequestRelation::New,
            &self.instance_id,
            None,
            Some((ForegroundEngine::Claude, worker, false)),
        )?;
        anyhow::ensure!(
            fresh
                && instruction.admission_epoch.as_deref()
                    == Some(super::stopping::admission_epoch_on(&tx, key)?.as_str()),
            "Legacy context no longer belongs to the current admission epoch"
        );
        instruction.recovered_claude_session = Some(native);
        tx.execute(
            "UPDATE interaction_instructions SET doc=?2 WHERE id=?1",
            params![instruction.id, serde_json::to_string(&instruction)?],
        )?;
        tx.commit()?;
        Ok((instruction, true))
    }

    pub fn interaction_recover_telegram_owner(&self, id: &str, human: i64) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let changed = recover_on(
            &tx,
            id,
            human,
            &self.instance_id,
            false,
            Some(TelegramRecovery::OwnerSocket),
        )?;
        tx.commit()?;
        Ok(changed)
    }

    /// Bind a queued dispatch to its captured ingress generation. Automatic
    /// continuations keep this binding; explicit known-unsent recovery clears it.
    pub fn interaction_bind_epoch(&self, id: &str, human: i64, epoch: &str) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let raw: String = tx.query_row(
            "SELECT i.doc FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id
             WHERE i.id=?1 AND s.human_id=?2 AND i.phase='queued'",
            params![id, human], |r| r.get(0),
        )?;
        let mut i: crate::interaction::Instruction = serde_json::from_str(&raw)?;
        if i.admission_epoch.as_deref().is_some_and(|old| old != epoch) {
            return Err(anyhow!(
                "Queued input cannot adopt a later admission generation"
            ));
        }
        i.admission_epoch = Some(epoch.to_owned());
        tx.execute(
            "UPDATE interaction_instructions SET doc=?2 WHERE id=?1",
            params![id, serde_json::to_string(&i)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    pub fn interaction_recent(
        &self,
        human: i64,
        target: SessionKey,
    ) -> Result<Vec<crate::interaction::Instruction>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt=conn.prepare("SELECT i.id FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id JOIN sessions t ON t.id=i.session_id WHERE s.human_id=?1 AND t.chat_id=?2 AND t.thread_id=?3 ORDER BY i.sequence DESC LIMIT 128")?;
        let ids = stmt
            .query_map(params![human, target.chat_id, target.thread_id], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        drop(conn);
        ids.iter()
            .map(|id| {
                self.interaction_instruction(id, human)?
                    .context("Interaction ownership changed")
            })
            .collect()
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
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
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
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap();
        store
            .record_turn_native_thread(turn, target.codex_thread_id.as_deref().unwrap())
            .unwrap();
        turn
    }
    #[test]
    fn application_requests_remain_distinct_inside_one_execution() {
        use crate::interaction::{RequestRelation as R, TransportPhase as P};
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let session = target(&store, 7, 100);
        let source = input(1, &[session.id]);
        let (a, fresh) = store
            .interaction_admit(&source, session.key, R::New)
            .unwrap();
        assert!(fresh);
        let (b, _) = store
            .interaction_admit(&input(2, &[session.id]), session.key, R::New)
            .unwrap();
        let (correction, _) = store
            .interaction_admit(
                &input(3, &[session.id]),
                session.key,
                R::Amends(a.requests.clone()),
            )
            .unwrap();
        assert_eq!((a.sequence, b.sequence, correction.sequence), (1, 2, 3));
        assert_eq!(correction.requests, a.requests);
        assert_ne!(a.requests, b.requests);
        let execution = local(&store, &session);
        for instruction in [&a, &b] {
            store
                .interaction_transport(&instruction.id, 100, execution, P::Submitting, None)
                .unwrap();
            store
                .interaction_transport(
                    &instruction.id,
                    100,
                    execution,
                    P::Accepted,
                    Some("physical-turn"),
                )
                .unwrap();
        }
        store
            .record_turn_finished(execution, "completed", Some("An answer for A only"))
            .unwrap();
        assert_eq!(
            store
                .interaction_instruction(&b.id, 100)
                .unwrap()
                .unwrap()
                .phase,
            P::Accepted
        );
        let (again, fresh) = store
            .interaction_admit(&source, session.key, R::New)
            .unwrap();
        assert!(!fresh);
        assert_eq!(again.phase, P::Accepted);
        assert_eq!(
            store
                .interaction_for_update(3, session.key, 100)
                .unwrap()
                .unwrap()
                .id,
            correction.id
        );
        assert_eq!(
            store.interaction_reply(&source.origin, 100).unwrap()[0].id,
            a.id
        );
        assert!(
            store
                .interaction_reply(&source.origin, 200)
                .unwrap()
                .is_empty()
        );
        let before = store.interaction_recent(100, session.key).unwrap();
        let after = store.interaction_recent(100, session.key).unwrap();
        assert_eq!(before.len(), after.len());
        assert_eq!(after.len(), 3); // Status reads create no instruction/revision.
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

    #[test]
    fn restart_preserves_uncertainty_and_only_unsent_work_can_be_recovered() {
        use crate::interaction::{RequestRelation as R, TransportPhase as P};
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let session = target(&store, 7, 100);
        let source = input(1, &[session.id]);
        let (unsent, _) = store
            .interaction_admit(&source, session.key, R::New)
            .unwrap();
        let (unknown, _) = store
            .interaction_admit(&input(2, &[session.id]), session.key, R::New)
            .unwrap();
        let execution = local(&store, &session);
        store
            .interaction_transport(&unknown.id, 100, execution, P::Steering, None)
            .unwrap();
        drop(store);
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let (again, fresh) = store
            .interaction_admit(&source, session.key, R::New)
            .unwrap();
        assert!(!fresh);
        assert_eq!(again.phase, P::RetainedUnsent);
        assert_eq!(
            store
                .interaction_instruction(&unknown.id, 100)
                .unwrap()
                .unwrap()
                .phase,
            P::Uncertain
        );
        assert!(!store.interaction_recover(&unknown.id, 100, None).unwrap());
        assert!(store.interaction_recover(&unsent.id, 100, None).unwrap());
        assert!(!store.interaction_recover(&unsent.id, 100, None).unwrap());
        let accepted = store
            .interaction_transport(
                &unknown.id,
                100,
                execution,
                P::Accepted,
                Some("actual-turn"),
            )
            .unwrap();
        assert_eq!(accepted.phase, P::Accepted);
        assert!(
            store
                .interaction_transport(
                    &unknown.id,
                    100,
                    execution,
                    P::Accepted,
                    Some("different-turn")
                )
                .is_err()
        );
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

    /// Harmonic Flow, 2026-12-09: a session's goal set reached the console an
    /// hour later, after the same session had completed the goal, and started
    /// a Stop-hook loop. A later clear withdraws an undelivered set.
    #[test]
    fn a_pending_session_goal_set_is_withdrawn_but_controls_and_human_text_stay() {
        use crate::interaction::{RequestRelation as R, TransportPhase as P};
        use serde_json::json;
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let session = target(&store, 7, 100);
        let mut admitted = Vec::new();
        for (event, text, session_goal) in [
            (1, "/goal notify Perillas", true),
            (2, "/goal clear", true),
            (3, "/goal ship it", false),
            (4, "Please continue", true),
        ] {
            let mut source = input(event, &[session.id]);
            source.text = text.into();
            let (instruction, _) = store
                .interaction_admit(&source, session.key, R::New)
                .unwrap();
            if session_goal {
                store
                    .conn
                    .lock()
                    .unwrap()
                    .execute(
                        "INSERT INTO interaction_session_authors(input_id,doc) VALUES(?1,?2)",
                        params![
                            instruction.input_id,
                            json!({"kind":"session_request","claude_goal":true}).to_string()
                        ],
                    )
                    .unwrap();
            }
            admitted.push(instruction);
        }
        // Another topic's pending set is not touched.
        let other = target(&store, 9, 100);
        let mut source = input(5, &[other.id]);
        source.text = "/goal elsewhere".into();
        let (elsewhere, _) = store.interaction_admit(&source, other.key, R::New).unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO interaction_session_authors(input_id,doc) VALUES(?1,?2)",
                params![
                    elsewhere.input_id,
                    json!({"kind":"session_request","claude_goal":true}).to_string()
                ],
            )
            .unwrap();
        let withdrawn = store
            .cancel_pending_claude_goal_sets(session.key, 100)
            .unwrap();
        assert_eq!(withdrawn, vec![admitted[0].id.clone()]);
        let phase = |id: &str| {
            store
                .interaction_instruction(id, 100)
                .unwrap()
                .unwrap()
                .phase
        };
        assert_eq!(phase(&admitted[0].id), P::Cancelled);
        for kept in &admitted[1..] {
            assert_ne!(phase(&kept.id), P::Cancelled);
        }
        assert_ne!(phase(&elsewhere.id), P::Cancelled);
        // Once a set crossed the submission fence it is never withdrawn.
        let mut source = input(6, &[session.id]);
        source.text = "/goal later".into();
        let (late, _) = store
            .interaction_admit(&source, session.key, R::New)
            .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO interaction_session_authors(input_id,doc) VALUES(?1,?2)",
                params![
                    late.input_id,
                    json!({"kind":"session_request","claude_goal":true}).to_string()
                ],
            )
            .unwrap();
        let execution = local(&store, &session);
        store
            .interaction_transport(&late.id, 100, execution, P::Submitting, None)
            .unwrap();
        assert!(
            store
                .cancel_pending_claude_goal_sets(session.key, 100)
                .unwrap()
                .is_empty()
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
        assert!(
            store
                .interaction_transport(&a.id, 100, execution, P::Submitting, None)
                .is_err()
        );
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
