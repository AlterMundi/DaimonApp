//! Direct portable workers use the canonical routed instruction and result.
use super::*;
use crate::{
    execution::Harness,
    interaction::{ClaudeGoalResume, Delivery, Instruction, SourceInput, TransportPhase as Phase},
};
use anyhow::bail;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Terminal evidence obtained from the owner-selected Claude console reader.
/// Worker outcome frames cannot supply this recovery authority.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ConsoleTerminalReceipt {
    pub input_id: Uuid,
    pub session_id: Uuid,
    pub root_id: Uuid,
    pub answer_id: Uuid,
    pub terminal_id: Uuid,
    pub text: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ConsoleUnansweredReceipt {
    pub input_id: Uuid,
    pub session_id: Uuid,
    pub root_id: Uuid,
}

#[derive(Debug)]
pub(crate) struct ClaudeContextUnavailable;

impl std::fmt::Display for ClaudeContextUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The selected conversation context is unavailable")
    }
}

impl std::error::Error for ClaudeContextUnavailable {}

#[derive(Debug)]
pub(crate) struct ClaudeGoalResumeUnavailable;

impl std::fmt::Display for ClaudeGoalResumeUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The confirmed Claude pause no longer matches the selected session")
    }
}

impl std::error::Error for ClaudeGoalResumeUnavailable {}

pub(super) fn claude_rejected_before_work(turn: &str) -> String {
    format!(
        "EXISTS(
        SELECT 1 FROM interaction_instructions root
        JOIN bot_state binding ON binding.key='execution_root:'||{turn}.id
          AND binding.value=json_quote(root.id)
        JOIN interaction_sources source ON source.id=root.input_id
        WHERE root.phase='rejected' AND root.session_id={turn}.session_id
          AND json_extract(root.doc,'$.local_turn')={turn}.id
          AND json_extract(root.doc,'$.native_thread')={turn}.native_thread_id
          AND json_extract(root.doc,'$.native_turn') IS NULL
          AND coalesce(json_extract(root.doc,'$.native_input_accepted'),0)=0
          AND coalesce(json_extract(root.doc,'$.native_claude_resume_fenced'),0)=0
          AND json_type(root.doc,'$.subscription_limit') IS NULL
          AND NOT EXISTS(SELECT 1 FROM native_input_receipts n WHERE n.update_id=source.update_id)
          AND NOT EXISTS(SELECT 1 FROM interaction_instructions steer
                         WHERE steer.session_id=root.session_id AND steer.id<>root.id
                           AND json_extract(steer.doc,'$.local_turn')={turn}.id)
    )"
    )
}

pub(super) fn telegram_original_epoch(
    conn: &Connection,
    source: &SourceInput,
    target: SessionKey,
) -> Result<Option<String>> {
    telegram_original_epoch_on(conn, source, target, None, true)
}

pub(super) fn telegram_original_epoch_for_parent(
    conn: &Connection,
    source: &SourceInput,
    parent: &Instruction,
) -> Result<Option<String>> {
    let accepted_parent = if parent.phase == Phase::Accepted {
        parent
            .local_turn
            .zip(parent.native_thread.as_deref())
            .zip(parent.native_turn.as_deref())
            .map(|((local, thread), turn)| (local, thread, turn))
    } else {
        None
    };
    telegram_original_epoch_on(conn, source, parent.target, accepted_parent, false)
}

const MAX_TELEGRAM_ALBUM_MEMBERS: usize = crate::files::MAX_TELEGRAM_ALBUM_FILES;

fn compatible_album_member(
    update: &crate::telegram::Update,
    anchor: &crate::telegram::Message,
    human: i64,
) -> bool {
    update.direct_human_attachment
        && update.message.as_ref().is_some_and(|message| {
            message.chat.id == anchor.chat.id
                && message.message_thread_id == anchor.message_thread_id
                && message.media_group_id == anchor.media_group_id
                && message
                    .from
                    .as_ref()
                    .is_some_and(|sender| sender.id == human && !sender.is_bot)
                && message.reply_to_message.as_ref().is_none_or(|reply| {
                    anchor
                        .reply_to_message
                        .as_ref()
                        .is_some_and(|first| first.message_id == reply.message_id)
                })
        })
}

pub(crate) fn album_text<'a>(captions: impl IntoIterator<Item = &'a str>) -> String {
    captions
        .into_iter()
        .filter(|caption| !caption.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Instruction, window, reset, Gateway session and pinned native session of a due quota cut.
pub(crate) type DueClaudeQuota = (String, String, i64, i64, String);

/// Instruction, reset, Gateway session and pinned native session of a due Muse quota refusal.
pub(crate) type DueMuseQuota = (String, i64, i64, String);

fn newer_quota_original_on(conn: &Connection, id: &str) -> Result<bool> {
    // A message still waiting behind this refusal is not new direction.
    let waiting = agy_behind_refusal("w", "prior");
    Ok(conn.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM interaction_instructions prior
          JOIN interaction_sources x ON x.id=prior.input_id
          JOIN sessions s ON s.id=prior.session_id
          WHERE prior.id=?1 AND (EXISTS(SELECT 1 FROM incoming_updates newer
            WHERE newer.update_id>x.update_id
              AND json_extract(newer.payload_json,'$.message.from.id')=x.human_id
              AND json_extract(newer.payload_json,'$.message.chat.id')=s.chat_id
              AND json_extract(newer.payload_json,'$.message.message_thread_id')=s.thread_id
              AND NOT EXISTS(SELECT 1 FROM interaction_sources nw
                JOIN interaction_instructions w ON w.input_id=nw.id AND w.session_id=s.id
                WHERE nw.update_id=newer.update_id AND {waiting}))
          OR EXISTS(SELECT 1 FROM conversation_inputs newer
            WHERE newer.session_id=s.id AND newer.human_id=x.human_id AND newer.retired=0
              AND julianday(newer.created_at)>julianday(x.created_at)
              AND json_extract(newer.doc,'$.paired_actor')=1
              AND NOT EXISTS(SELECT 1 FROM interaction_sources nw
                JOIN interaction_instructions w ON w.input_id=nw.id AND w.session_id=s.id
                WHERE nw.channel='conversation' AND nw.event_id=newer.id AND {waiting}))))"
        ),
        [id],
        |r| r.get(0),
    )?)
}

/// Recheck the one-shot continuation against its frozen owner after admission.
pub(super) fn quota_continuation_allowed_on(
    conn: &Connection,
    input: &Instruction,
    author: &Value,
) -> Result<bool> {
    if author["kind"] != "quota_recovery"
        || author["authorized_human"].as_i64() != Some(input.human_id)
    {
        return Ok(false);
    }
    let Some(prior) = author["original_instruction"].as_str() else {
        return Ok(false);
    };
    let exposed = input.phase == Phase::Submitting;
    if !exposed && newer_quota_original_on(conn, prior)? {
        return Ok(false);
    }
    let waiting = agy_behind_refusal("newer", "prior");
    Ok(conn.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM interaction_instructions prior
         JOIN turns cut ON cut.id=json_extract(prior.doc,'$.local_turn')
         JOIN conversation_entry_generations g ON g.session_id=cut.session_id
           AND cut.execution_generation=g.generation
         WHERE prior.id=?1 AND prior.session_id=?2 AND prior.phase IN ('rejected','uncertain')
           AND cut.status='failed' AND cut.execution_harness IN ('claude','muse','antigravity')
           AND json_extract(prior.doc,'$.quota_recovery.claim')=?4
           AND (CASE WHEN json_type(prior.doc,'$.quota_recovery.arm')='object'
              THEN EXISTS(SELECT 1 FROM turns pin
                  WHERE pin.id=json_extract(prior.doc,'$.quota_recovery.arm.pinned_turn')
                    AND pin.session_id=cut.session_id AND pin.execution_generation=cut.execution_generation
                    AND pin.status='completed' AND pin.execution_harness='claude'
                    AND pin.native_thread_id=?3 AND pin.execution_native_scope=?5
                    AND pin.execution_native_scope=cut.execution_native_scope)
              ELSE cut.native_thread_id=?3 END)
           AND (?6 OR NOT EXISTS(SELECT 1 FROM interaction_instructions newer
             JOIN interaction_sources original ON original.id=newer.input_id
             WHERE newer.session_id=prior.session_id AND newer.sequence>prior.sequence
               AND (original.channel='conversation' OR original.channel LIKE 'telegram:%')
               AND NOT {waiting})))"),
        params![
            author["original_instruction"].as_str(),
            input.target_session,
            author["pinned_native_session"].as_str(),
            input.id,
            author["pinned_native_scope"].as_str(),
            exposed,
        ],
        |row| row.get(0),
    )?)
}

pub(crate) struct ClaudeQuotaArm<'a> {
    pub instruction: &'a str,
    pub authorization: i64,
    pub pinned_turn: i64,
    pub returns: &'a [String],
}

fn quota_arm_candidate_on(
    conn: &Connection,
    cfg: &crate::interaction::InteractionConfig,
    arm: &ClaudeQuotaArm<'_>,
    writer: &str,
) -> Result<(SessionKey, i64, String, i64, String, String)> {
    let id = arm.instruction;
    let prior = super::interaction::instruction_on(conn, id, cfg.human_id)?
        .context("Retained quota original not found")?;
    anyhow::ensure!(
        prior.phase == Phase::Rejected
            && cfg.claude_quota_resume(prior.target.thread_id)
            && cfg
                .portable_route(prior.target)
                .is_some_and(|(engine, _)| engine == crate::interaction::ForegroundEngine::Claude)
            && !newer_quota_original_on(conn, id)?
            && current_on(conn, &prior, writer)?,
        "Quota evidence superseded, held, or outside the selected Claude topic"
    );
    let row:Option<(String,i64,String,String)> = conn.query_row(
        "SELECT json_extract(i.doc,'$.subscription_limit.window'),
                json_extract(i.doc,'$.subscription_limit.resets_at'),
                pin.native_thread_id,pin.execution_native_scope
         FROM interaction_instructions i JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn')
         JOIN sessions s ON s.id=i.session_id AND t.session_id=s.id
         JOIN conversation_entry_generations g ON g.session_id=s.id AND t.execution_generation=g.generation
         JOIN interaction_sources x ON x.id=i.input_id
         JOIN incoming_updates auth ON auth.update_id=?2
         JOIN turns pin ON pin.id=?4 AND pin.session_id=s.id
           AND pin.execution_generation=t.execution_generation AND pin.id<t.id
           AND pin.status='completed' AND pin.execution_harness='claude'
           AND pin.execution_native_scope=t.execution_native_scope
           AND json_extract(pin.execution_body,'$.beingRef')=json_extract(t.execution_body,'$.beingRef')
           AND json_extract(pin.execution_body,'$.embodimentId')=json_extract(t.execution_body,'$.embodimentId')
           AND json_extract(pin.execution_body,'$.incarnationId')=json_extract(t.execution_body,'$.incarnationId')
         WHERE i.id=?1 AND i.phase='rejected' AND t.status='failed' AND t.execution_harness='claude' AND s.busy=0
           AND t.from_user_id=s.creator_user_id AND x.human_id=s.creator_user_id
           AND x.origin_chat=s.chat_id AND x.origin_thread=s.thread_id AND x.channel LIKE 'telegram:%'
           AND json_extract(i.doc,'$.native_claude_quota_resume_observed.native')=t.native_thread_id
           AND json_extract(i.doc,'$.native_claude_quota_resume_observed.turn')=t.id
           AND json_extract(i.doc,'$.subscription_limit.window') IN ('five_hour','seven_day')
           AND json_extract(i.doc,'$.subscription_limit.resets_at')>?3
           AND json_extract(i.doc,'$.quota_recovery.claim') IS NULL
           AND auth.update_id>x.update_id
           AND json_extract(auth.payload_json,'$.direct_human_text')=1
           AND json_extract(auth.payload_json,'$.message.from.id')=x.human_id
           AND json_extract(auth.payload_json,'$.message.chat.id')=s.chat_id
           AND CAST(strftime('%s',auth.updated_at) AS INTEGER) BETWEEN ?3-28800 AND ?3
           AND EXISTS(SELECT 1 FROM turns cut JOIN interaction_instructions interrupted
                ON json_extract(interrupted.doc,'$.local_turn')=cut.id
              WHERE cut.session_id=s.id AND cut.id BETWEEN pin.id+1 AND t.id-1
                AND cut.status='failed' AND cut.execution_harness='claude'
                AND cut.execution_generation=pin.execution_generation
                AND cut.native_thread_id=pin.native_thread_id
                AND cut.execution_native_scope=pin.execution_native_scope
                AND interrupted.session_id=s.id AND interrupted.phase='uncertain'
                AND json_extract(interrupted.doc,'$.native_input_accepted')=1
                AND json_extract(interrupted.doc,'$.subscription_limit')=json_extract(i.doc,'$.subscription_limit'))",
        params![id,arm.authorization,Utc::now().timestamp(),arm.pinned_turn],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).optional()?;
    let (window, reset, native, scope) = row.context(
        "No matching completed session, interrupted quota receipt and retained authorization",
    )?;
    anyhow::ensure!(
        Uuid::parse_str(&native)?.to_string() == native && super::valid_claude_scope(&scope),
        "Invalid pinned Claude session"
    );
    anyhow::ensure!(
        super::session_requests::pinned_portable_returns_ready_on(
            conn,
            prior.target,
            cfg.human_id,
            arm.pinned_turn,
            arm.returns,
        )?,
        "A selected canonical return is missing, stale, or belongs to a different thread"
    );
    Ok((
        prior.target,
        prior.target_session,
        window,
        reset,
        native,
        scope,
    ))
}

fn authorized_claude_arm_on(
    conn: &Connection,
    id: &str,
    human: i64,
    authorization: i64,
) -> Result<(SessionKey, String, i64, String, Option<String>)> {
    conn.query_row(
        "SELECT s.chat_id,s.thread_id,json_extract(i.doc,'$.subscription_limit.window'),
                json_extract(i.doc,'$.quota_recovery.arm.reset'),json_extract(auth.payload_json,'$.message.text'),
                json_extract(i.doc,'$.quota_recovery.arm.pinned_native_session')
         FROM interaction_instructions i JOIN sessions s ON s.id=i.session_id
         JOIN incoming_updates auth ON auth.update_id=?3
         JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
         WHERE i.id=?1 AND s.creator_user_id=?2 AND i.phase='rejected'
           AND json_extract(i.doc,'$.quota_recovery.arm.type')='explicit_quota_arm_v1'
           AND json_extract(i.doc,'$.quota_recovery.claim') IS NULL
           AND ?3>json_extract(i.doc,'$.quota_recovery.arm.authorization_update')
           AND json_extract(auth.payload_json,'$.direct_human_text')=1
           AND json_extract(auth.payload_json,'$.message.from.id')=?2
           AND json_extract(auth.payload_json,'$.message.chat.id')=s.chat_id
           AND length(trim(json_extract(auth.payload_json,'$.message.text')))>0
           AND length(CAST(json_extract(auth.payload_json,'$.message.text') AS BLOB))<=4096
           AND CAST(strftime('%s',auth.updated_at) AS INTEGER)
               BETWEEN json_extract(i.doc,'$.quota_recovery.arm.reset') AND ?4",
        params![id, human, authorization, Utc::now().timestamp()],
        |row| {
            Ok((
                SessionKey::new(row.get(0)?, Some(row.get(1)?)),
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        },
    )
    .optional()?
    .context("No unclaimed armed Claude resume with fresh paired authorization")
}

#[cfg(target_os = "linux")]
pub(crate) type ClaudeResumeBoundary = (String, Uuid, String, String, bool);

impl Store {
    pub(crate) fn authorized_claude_arm(
        &self,
        id: &str,
        human: i64,
        authorization: i64,
    ) -> Result<(SessionKey, String, i64, Option<String>)> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (key, window, reset, _, native) =
            authorized_claude_arm_on(&conn, id, human, authorization)?;
        Ok((key, window, reset, native))
    }
    pub(crate) fn claude_quota_arm_candidate(
        &self,
        cfg: &crate::interaction::InteractionConfig,
        arm: &ClaudeQuotaArm<'_>,
    ) -> Result<(SessionKey, i64, String, i64, String)> {
        let (key, topic, window, reset, native, _) = quota_arm_candidate_on(
            &self.conn.lock().expect("store mutex poisoned"),
            cfg,
            arm,
            &self.instance_id,
        )?;
        Ok((key, topic, window, reset, native))
    }

    pub(crate) fn claude_quota_arm(
        &self,
        cfg: &crate::interaction::InteractionConfig,
        arm: &ClaudeQuotaArm<'_>,
        profile: &str,
        expected_reset: i64,
    ) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = arm.instruction;
        let (key, _, window, reset, native, scope) =
            quota_arm_candidate_on(&tx, cfg, arm, &self.instance_id)?;
        anyhow::ensure!(
            expected_reset == reset,
            "Quota reset changed during observation"
        );
        let old: Option<String> = tx.query_row(
            "SELECT json_extract(doc,'$.quota_recovery.arm')
            FROM interaction_instructions WHERE id=?1",
            [id],
            |row| row.get(0),
        )?;
        let receipt = if let Some(old) = old {
            let value: Value = serde_json::from_str(&old)?;
            anyhow::ensure!(
                value["authorization_update"] == arm.authorization
                    && value["profile"] == profile
                    && value["pinned_turn"] == arm.pinned_turn
                    && value["returns"] == json!(arm.returns),
                "Existing quota arm is immutable"
            );
            value
        } else {
            let value = json!({"type":"explicit_quota_arm_v1","profile":profile,
                "authorization_update":arm.authorization,"observed_at":now_string(),"reset":reset,
                "pinned_turn":arm.pinned_turn,"pinned_native_session":native,"pinned_native_scope":scope,
                "returns":arm.returns});
            tx.execute("UPDATE interaction_instructions SET doc=json_set(doc,'$.quota_recovery.arm',json(?2))
                WHERE id=?1",params![id,value.to_string()])?;
            value
        };
        tx.commit()?;
        Ok(
            json!({"status":"armed","instruction":id,"topic":key.thread_id,"window":window,
            "resets_at":reset,"authorization_update":arm.authorization,"armed_at":receipt["observed_at"],
            "pinned_native_session":native,"pinned_turn":arm.pinned_turn,
            "native_submission":false}),
        )
    }

    pub(crate) fn due_claude_quota_original(
        &self,
        key: SessionKey,
        human: i64,
        profile: &str,
    ) -> Result<Option<DueClaudeQuota>> {
        self.due_claude_quota(key, human, profile, false)
    }

    /// A quota cut whose reset is still ahead, for a failover capacity probe.
    /// Explicit owner arms keep their reset. The read-only probe repeats every
    /// five minutes until the reset, so a slot that frees later is still used.
    pub(crate) fn due_claude_quota_failover(
        &self,
        key: SessionKey,
        human: i64,
        profile: &str,
    ) -> Result<Option<DueClaudeQuota>> {
        self.due_claude_quota(key, human, profile, true)
    }

    fn due_claude_quota(
        &self,
        key: SessionKey,
        human: i64,
        profile: &str,
        failover: bool,
    ) -> Result<Option<DueClaudeQuota>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if super::stopping::fenced_on(&tx, key)? || super::maintenance_writer_held_on(&tx, key)? {
            return Ok(None);
        }
        let counter = if failover {
            "failover_probes"
        } else {
            "probes"
        };
        let candidate: Option<DueClaudeQuota>=tx.query_row(
            &format!("SELECT i.id,json_extract(i.doc,'$.subscription_limit.window'),
                    json_extract(i.doc,'$.subscription_limit.resets_at'),s.id,t.native_thread_id
             FROM interaction_instructions i JOIN sessions s ON s.id=i.session_id
             JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn') AND t.session_id=s.id
             JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
             WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND s.busy=0
               AND i.phase IN ('rejected','uncertain') AND t.status='failed'
               AND t.native_thread_id IS NOT NULL
               AND coalesce(json_extract(i.doc,'$.quota_recovery.profile'),
                   json_extract(i.doc,'$.quota_recovery.arm.profile'))=?4
               AND json_extract(i.doc,'$.quota_recovery.claim') IS NULL
               AND (?6 OR coalesce(json_extract(i.doc,'$.quota_recovery.{counter}'),0)<4)
               AND coalesce(json_extract(i.doc,'$.quota_recovery.last_probe'),0)<=?5-300
               AND (CASE WHEN ?6
                    THEN json_extract(i.doc,'$.quota_recovery.arm') IS NULL
                         AND json_extract(i.doc,'$.subscription_limit.resets_at') BETWEEN ?5+1 AND ?5+8*86400
                    ELSE json_extract(i.doc,'$.subscription_limit.resets_at') BETWEEN ?5-86400 AND ?5 END)
               AND NOT EXISTS(SELECT 1 FROM interaction_instructions newer
                   JOIN interaction_sources x ON x.id=newer.input_id
                   WHERE newer.session_id=i.session_id AND newer.sequence>i.sequence
                     AND (x.channel='conversation' OR x.channel LIKE 'telegram:%'))
             ORDER BY i.sequence DESC LIMIT 1"),
            params![key.chat_id,key.thread_id,human,profile,Utc::now().timestamp(),failover],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
        ).optional()?;
        if let Some((id, _, _, _, _)) = &candidate {
            if newer_quota_original_on(&tx, id)? {
                return Ok(None);
            }
            tx.execute(
                &format!(
                    "UPDATE interaction_instructions SET doc=json_set(doc,
                '$.quota_recovery.{counter}',coalesce(json_extract(doc,'$.quota_recovery.{counter}'),0)+1,
                '$.quota_recovery.last_probe',?2) WHERE id=?1"
                ),
                params![id, Utc::now().timestamp()],
            )?;
        }
        tx.commit()?;
        Ok(candidate)
    }

    pub(crate) fn claim_claude_quota_original(
        &self,
        cfg: &crate::interaction::InteractionConfig,
        key: SessionKey,
        id: &str,
        profile: &str,
        reset: i64,
    ) -> Result<Option<Instruction>> {
        self.claim_claude_quota(cfg, key, id, profile, reset, None, false)
    }

    /// Claim the continuation before the reset because the pinned slot's
    /// failover target verified capacity. The worker moves the session there.
    pub(crate) fn claim_claude_quota_failover(
        &self,
        cfg: &crate::interaction::InteractionConfig,
        key: SessionKey,
        id: &str,
        profile: &str,
        reset: i64,
    ) -> Result<Option<Instruction>> {
        self.claim_claude_quota(cfg, key, id, profile, reset, None, true)
    }

    pub(crate) fn claim_claude_quota_with_authorization(
        &self,
        cfg: &crate::interaction::InteractionConfig,
        key: SessionKey,
        id: &str,
        profile: &str,
        reset: i64,
        authorization: Option<i64>,
    ) -> Result<Option<Instruction>> {
        self.claim_claude_quota(cfg, key, id, profile, reset, authorization, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn claim_claude_quota(
        &self,
        cfg: &crate::interaction::InteractionConfig,
        key: SessionKey,
        id: &str,
        profile: &str,
        reset: i64,
        authorization: Option<i64>,
        failover: bool,
    ) -> Result<Option<Instruction>> {
        anyhow::ensure!(
            !(failover && authorization.is_some()),
            "An explicit arm keeps its verified reset"
        );
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current_direction = if let Some(authorization) = authorization {
            let (authorized, _, selected_reset, text, _) =
                authorized_claude_arm_on(&tx, id, cfg.human_id, authorization)?;
            anyhow::ensure!(
                authorized == key && selected_reset == reset,
                "Armed recovery changed"
            );
            Some(text)
        } else {
            None
        };
        let Some(prior) = super::interaction::instruction_on(&tx, id, cfg.human_id)? else {
            return Ok(None);
        };
        let Some(native) = &prior.native_thread else {
            return Ok(None);
        };
        let Some(epoch) = &prior.admission_epoch else {
            return Ok(None);
        };
        let Some((engine, worker)) = cfg
            .portable_route(key)
            .filter(|(engine, _)| *engine == crate::interaction::ForegroundEngine::Claude)
        else {
            return Ok(None);
        };
        if prior.target != key
            || !cfg.claude_quota_resume(key.thread_id)
            || newer_quota_original_on(&tx, id)?
            || !current_on(&tx, &prior, &self.instance_id)?
        {
            return Ok(None);
        }
        let eligible = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_instructions i JOIN turns t ON t.id=?2
             JOIN sessions s ON s.id=i.session_id AND t.session_id=s.id
             JOIN conversation_entry_generations g ON g.session_id=s.id AND t.execution_generation=g.generation
             WHERE i.id=?1 AND i.phase IN ('rejected','uncertain') AND t.status='failed'
               AND t.execution_harness='claude' AND t.native_thread_id=?3 AND s.busy=0
               AND (?7 OR (coalesce(json_extract(i.doc,'$.quota_recovery.profile'),
                   json_extract(i.doc,'$.quota_recovery.arm.profile'))=?4
                   AND json_extract(i.doc,'$.quota_recovery.last_probe')>=?6-30))
               AND json_extract(i.doc,'$.quota_recovery.claim') IS NULL
               AND json_extract(i.doc,'$.subscription_limit.resets_at')=?5
               AND NOT EXISTS(SELECT 1 FROM interaction_instructions newer
                   JOIN interaction_sources x ON x.id=newer.input_id
                   WHERE newer.session_id=i.session_id AND newer.sequence>i.sequence
                     AND (x.channel='conversation' OR x.channel LIKE 'telegram:%')))",
            params![id,prior.local_turn,native,profile,reset,Utc::now().timestamp(),authorization.is_some()],|r|r.get::<_,bool>(0),
        )?;
        let now = Utc::now().timestamp();
        let window = if failover {
            now + 1..=now + 8 * 86400
        } else {
            now - 86400..=now
        };
        if !eligible || !window.contains(&reset) {
            return Ok(None);
        }
        let original = super::routing::source_on(&tx, id, cfg.human_id)?;
        let origin = original.origin;
        let explicit: Option<String> = tx.query_row(
            "SELECT json_extract(doc,'$.quota_recovery.arm') FROM interaction_instructions WHERE id=?1",
            [id],
            |r| r.get(0),
        )?;
        let explicit = explicit
            .map(|value| serde_json::from_str::<Value>(&value))
            .transpose()?;
        if failover && explicit.is_some() {
            return Ok(None);
        }
        let mut text = if let Some(arm) = &explicit {
            let pinned_turn = arm["pinned_turn"]
                .as_i64()
                .context("Missing completed Claude pin")?;
            let returns = serde_json::from_value::<Vec<String>>(arm["returns"].clone())?;
            if !super::session_requests::pinned_portable_returns_ready_on(
                &tx,
                key,
                cfg.human_id,
                pinned_turn,
                &returns,
            )? {
                return Ok(None);
            }
            let returns = returns.join(", ");
            format!(
                "Claude capacity was verified after the interruption. Resume the plan already retained in this native session by reading these exact canonical local requests with session_receive: {returns}. Check the retained session_requests inventory for any other receipts you were waiting for. Report which returns you incorporated. Preserve uncertain previous effects and do not repeat the interrupted input or any helper assignments."
            )
        } else {
            let verified = if failover {
                "Capacity on another Claude subscription slot has been verified; this session continues there before the original reset."
            } else {
                "The Claude subscription reset has been verified."
            };
            format!(
                "{verified} Continue the exact retained task below in this session. The prior turn ended before native work. Original paired human text, retained as history:\n\n{}",
                original.text
            )
        };
        if let Some(direction) = current_direction {
            text.push_str(
                "\n\nCurrent paired human instruction, received after the quota reset:\n\n",
            );
            text.push_str(&direction);
        }
        let source = SourceInput {
            channel: "local-quota-recovery".into(),
            event_id: Uuid::new_v5(
                &Uuid::NAMESPACE_URL,
                format!("claude-quota:{id}:{reset}").as_bytes(),
            )
            .to_string(),
            update_id: None,
            human_id: cfg.human_id,
            target_sessions: vec![prior.target_session],
            origin,
            text,
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
        };
        let mut author = json!({"kind":"quota_recovery","authorized_human":cfg.human_id,
            "original_instruction":id,"pinned_native_session":native,"profile":profile,"observed_reset":reset});
        if let Some(arm) = explicit {
            author["pinned_native_session"] = arm["pinned_native_session"].clone();
            author["pinned_native_scope"] = arm["pinned_native_scope"].clone();
            author["authorization_update"] = arm["authorization_update"].clone();
        }
        if let Some(authorization) = authorization {
            author["revalidated_by_update"] = json!(authorization);
        }
        let (next, fresh) = super::interaction::admit_local_session_on(
            &tx,
            &source,
            key,
            crate::interaction::RequestRelation::Context(prior.requests.clone()),
            &self.instance_id,
            Some((engine, &worker.transport.source, worker.agy_cli)),
            epoch,
        )?;
        anyhow::ensure!(fresh, "Quota continuation already exists");
        crate::interaction::portable_handoff_packet(&next, &author)?;
        tx.execute(
            "INSERT INTO interaction_session_authors VALUES(?1,?2)",
            params![next.input_id, author.to_string()],
        )?;
        tx.execute("UPDATE interaction_instructions SET doc=json_set(doc,'$.quota_recovery.claim',?2) WHERE id=?1",
            params![id,next.id])?;
        if failover {
            tx.execute("UPDATE interaction_instructions SET doc=json_set(doc,'$.quota_recovery.failover',json('true')) WHERE id=?1",
                [id])?;
        }
        tx.commit()?;
        Ok(Some(next))
    }

    /// The latest bound quota refusal before work of a portable provider
    /// (Muse, or Antigravity through the agy CLI) in this topic whose reset has
    /// passed, for one model-free capacity observation: four observations
    /// five minutes apart, then hourly, at most 24 within a day after the
    /// reset. A subscription that stays exhausted longer keeps the original
    /// retained and continues nothing.
    pub(crate) fn due_portable_quota(
        &self,
        key: SessionKey,
        human: i64,
        profile: &str,
        harness: Harness,
    ) -> Result<Option<DueMuseQuota>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if super::stopping::fenced_on(&tx, key)? || super::maintenance_writer_held_on(&tx, key)? {
            return Ok(None);
        }
        let now = Utc::now().timestamp();
        let waiting = agy_behind_refusal("newer", "i");
        let candidate: Option<DueMuseQuota> = tx
            .query_row(
                &format!("SELECT i.id,json_extract(i.doc,'$.subscription_limit.resets_at'),s.id,t.native_thread_id
             FROM interaction_instructions i JOIN sessions s ON s.id=i.session_id
             JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn') AND t.session_id=s.id
             JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
             WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND s.busy=0
               AND i.phase='rejected' AND t.status='failed' AND t.execution_harness=?6
               AND t.native_thread_id IS NOT NULL
               AND json_extract(i.doc,'$.native_claude_quota_resume_observed.turn')=t.id
               AND json_extract(i.doc,'$.quota_recovery.profile')=?4
               AND json_extract(i.doc,'$.quota_recovery.claim') IS NULL
               AND coalesce(json_extract(i.doc,'$.quota_recovery.probes'),0)<24
               AND coalesce(json_extract(i.doc,'$.quota_recovery.last_probe'),0)<=?5-
                   (CASE WHEN coalesce(json_extract(i.doc,'$.quota_recovery.probes'),0)<4
                    THEN 300 ELSE 3600 END)
               AND json_extract(i.doc,'$.subscription_limit.window')='provider_tier'
               AND json_extract(i.doc,'$.subscription_limit.resets_at') BETWEEN ?5-86400 AND ?5
               AND NOT EXISTS(SELECT 1 FROM interaction_instructions newer
                   JOIN interaction_sources x ON x.id=newer.input_id
                   WHERE newer.session_id=i.session_id AND newer.sequence>i.sequence
                     AND (x.channel='conversation' OR x.channel LIKE 'telegram:%')
                     AND NOT {waiting})
             ORDER BY i.sequence DESC LIMIT 1"),
                params![key.chat_id, key.thread_id, human, profile, now, harness.name()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if let Some((id, _, _, _)) = &candidate {
            if newer_quota_original_on(&tx, id)? {
                return Ok(None);
            }
            tx.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,
                '$.quota_recovery.probes',coalesce(json_extract(doc,'$.quota_recovery.probes'),0)+1,
                '$.quota_recovery.last_probe',?2) WHERE id=?1",
                params![id, now],
            )?;
        }
        tx.commit()?;
        Ok(candidate)
    }

    /// Claim the one continuation of a bound portable quota refusal after its
    /// reset and a verified capacity observation. Earlier refusals of the same
    /// window that nothing accepted since are carried in the same turn, oldest
    /// first, and claimed with it. Nothing is replayed: the continuation is a
    /// new attributed turn that quotes the retained originals as history.
    pub(crate) fn claim_portable_quota(
        &self,
        cfg: &crate::interaction::InteractionConfig,
        key: SessionKey,
        id: &str,
        profile: &str,
        reset: i64,
        selected: crate::interaction::ForegroundEngine,
    ) -> Result<Option<Instruction>> {
        const ORIGINAL_BYTES: usize = 3 * 1024;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(prior) = super::interaction::instruction_on(&tx, id, cfg.human_id)? else {
            return Ok(None);
        };
        let (Some(native), Some(epoch)) = (&prior.native_thread, &prior.admission_epoch) else {
            return Ok(None);
        };
        let Some((engine, worker)) = cfg
            .portable_route(key)
            .filter(|(engine, _)| *engine == selected)
        else {
            return Ok(None);
        };
        let harness = selected.harness();
        if prior.target != key
            || !cfg.provider_quota_resume(selected, key.thread_id)
            || super::stopping::fenced_on(&tx, key)?
            || super::maintenance_writer_held_on(&tx, key)?
            || newer_quota_original_on(&tx, id)?
            || !current_on(&tx, &prior, &self.instance_id)?
        {
            return Ok(None);
        }
        let now = Utc::now().timestamp();
        let waiting = agy_behind_refusal("newer", "i");
        let eligible = tx.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM interaction_instructions i JOIN turns t ON t.id=?2
             JOIN sessions s ON s.id=i.session_id AND t.session_id=s.id
             JOIN conversation_entry_generations g ON g.session_id=s.id AND t.execution_generation=g.generation
             WHERE i.id=?1 AND i.phase='rejected' AND t.status='failed'
               AND t.execution_harness=?7 AND t.native_thread_id=?3 AND s.busy=0
               AND json_extract(i.doc,'$.native_claude_quota_resume_observed.turn')=t.id
               AND json_extract(i.doc,'$.quota_recovery.profile')=?4
               AND json_extract(i.doc,'$.quota_recovery.last_probe')>=?6-30
               AND json_extract(i.doc,'$.quota_recovery.claim') IS NULL
               AND json_extract(i.doc,'$.subscription_limit.resets_at')=?5
               AND NOT EXISTS(SELECT 1 FROM interaction_instructions newer
                   JOIN interaction_sources x ON x.id=newer.input_id
                   WHERE newer.session_id=i.session_id AND newer.sequence>i.sequence
                     AND (x.channel='conversation' OR x.channel LIKE 'telegram:%')
                     AND NOT {waiting}))"),
            params![id, prior.local_turn, native, profile, reset, now, harness.name()],
            |r| r.get::<_, bool>(0),
        )?;
        if !eligible || !(now - 86400..=now).contains(&reset) {
            return Ok(None);
        }
        let earlier = {
            let mut query = tx.prepare(
                "SELECT i.id FROM interaction_instructions i
                 JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn') AND t.session_id=i.session_id
                 WHERE i.session_id=?1 AND i.sequence<?2 AND i.phase='rejected'
                   AND t.status='failed' AND t.execution_harness=?5
                   AND json_extract(i.doc,'$.native_claude_quota_resume_observed.turn')=t.id
                   AND json_extract(i.doc,'$.quota_recovery.profile')=?3
                   AND json_extract(i.doc,'$.quota_recovery.claim') IS NULL
                   AND json_extract(i.doc,'$.subscription_limit.resets_at')=?4
                   AND NOT EXISTS(SELECT 1 FROM interaction_instructions mid
                     WHERE mid.session_id=i.session_id AND mid.sequence>i.sequence
                       AND mid.sequence<?2 AND mid.phase<>'rejected')
                 ORDER BY i.sequence DESC LIMIT 3",
            )?;
            let mut ids = query
                .query_map(
                    params![
                        prior.target_session,
                        prior.sequence,
                        profile,
                        reset,
                        harness.name()
                    ],
                    |r| r.get::<_, String>(0),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ids.reverse();
            ids
        };
        let mut originals = Vec::new();
        for covered in earlier.iter().map(String::as_str).chain([id]) {
            let source = super::routing::source_on(&tx, covered, cfg.human_id)?;
            let mut text = source.text;
            if text.len() > ORIGINAL_BYTES {
                let mut cut = ORIGINAL_BYTES;
                while !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                text.truncate(cut);
                text.push_str(" [...]");
            }
            originals.push(text);
        }
        let retained = if let [only] = originals.as_slice() {
            format!("Original paired human text, retained as history:\n\n{only}")
        } else {
            let mut listed =
                String::from("Original paired human texts, oldest first, retained as history:");
            for (index, text) in originals.iter().enumerate() {
                listed.push_str(&format!("\n\n[{}] {text}", index + 1));
            }
            listed
        };
        let quota = match selected {
            crate::interaction::ForegroundEngine::Muse => "Muse subscription quota",
            _ => "Antigravity model quota",
        };
        let text = format!(
            "The {quota} reset has been verified. Continue the exact retained task \
             below in this topic. The prior turn ended on the {quota} before any native work. \
             {retained}"
        );
        let origin = super::routing::source_on(&tx, id, cfg.human_id)?.origin;
        let source = SourceInput {
            channel: "local-quota-recovery".into(),
            event_id: Uuid::new_v5(
                &Uuid::NAMESPACE_URL,
                format!("{}-quota:{id}:{reset}", harness.name()).as_bytes(),
            )
            .to_string(),
            update_id: None,
            human_id: cfg.human_id,
            target_sessions: vec![prior.target_session],
            origin,
            text,
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
        };
        let author = json!({"kind":"quota_recovery","authorized_human":cfg.human_id,
            "original_instruction":id,"pinned_native_session":native,"profile":profile,
            "observed_reset":reset,"harness":harness.name(),"carried_instructions":earlier});
        let (next, fresh) = super::interaction::admit_local_session_on(
            &tx,
            &source,
            key,
            crate::interaction::RequestRelation::Context(prior.requests.clone()),
            &self.instance_id,
            Some((engine, &worker.transport.source, worker.agy_cli)),
            epoch,
        )?;
        anyhow::ensure!(fresh, "Quota continuation already exists");
        crate::interaction::portable_handoff_packet(&next, &author)?;
        tx.execute(
            "INSERT INTO interaction_session_authors VALUES(?1,?2)",
            params![next.input_id, author.to_string()],
        )?;
        for claimed in earlier.iter().map(String::as_str).chain([id]) {
            tx.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.quota_recovery.claim',?2) WHERE id=?1",
                params![claimed, next.id],
            )?;
        }
        tx.commit()?;
        Ok(Some(next))
    }

    pub(crate) fn telegram_album_generation(&self, session_id: i64) -> Result<String> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT generation FROM conversation_entry_generations WHERE session_id=?1",
            [session_id],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn telegram_album_member_handled(&self, update: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM incoming_updates
             WHERE update_id=?1 AND instance_id=?2 AND status='handled')",
            params![update, self.instance_id],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn telegram_album_candidates(
        &self,
        anchor_id: i64,
        anchor: &crate::telegram::Message,
        human: i64,
    ) -> Result<Vec<crate::telegram::Update>> {
        if anchor.media_group_id.is_none() {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query = conn.prepare(
            "SELECT i.payload_json, i.status, i.instance_id, e.value, i.media_group_id
             FROM incoming_updates i
             LEFT JOIN bot_state e ON e.key='stop_input_epoch:'||i.update_id
             WHERE i.update_id>?1
               AND COALESCE(json_extract(i.payload_json,'$.message.chat.id'),
                            json_extract(i.payload_json,'$.callback_query.message.chat.id'))=?2
               AND COALESCE(json_extract(i.payload_json,'$.message.message_thread_id'),
                            json_extract(i.payload_json,'$.callback_query.message.message_thread_id'),0)=?3
             ORDER BY i.update_id LIMIT ?4",
        )?;
        let epoch: String = conn.query_row(
            "SELECT value FROM bot_state WHERE key='stop_input_epoch:'||?1",
            [anchor_id],
            |row| row.get(0),
        )?;
        let mut rows = query.query(params![
            anchor_id,
            anchor.chat.id,
            anchor.message_thread_id.unwrap_or(0),
            MAX_TELEGRAM_ALBUM_MEMBERS - 1,
        ])?;
        let mut members = Vec::new();
        while let Some(row) = rows.next()? {
            let update =
                crate::telegram::Update::from_journal(&row.get::<_, String>(0)?, row.get(4)?)?;
            if row.get::<_, String>(1)? != "received"
                || row.get::<_, String>(2)? != self.instance_id
                || row.get::<_, Option<String>>(3)?.as_deref() != Some(epoch.as_str())
                || !compatible_album_member(&update, anchor, human)
            {
                break;
            }
            members.push(update);
        }
        Ok(members)
    }
}

fn telegram_album_matches_on(
    conn: &Connection,
    source: &SourceInput,
    anchor_id: i64,
    anchor: &crate::telegram::Message,
    epoch: &str,
) -> Result<bool> {
    if source.telegram_album_members.is_empty() {
        return Ok(anchor.attachment_caption() == source.text);
    }
    if anchor.media_group_id.is_none()
        || source.telegram_album_members.len() >= MAX_TELEGRAM_ALBUM_MEMBERS
        || source.telegram_files.len() <= source.telegram_album_members.len()
    {
        return Ok(false);
    }
    let mut previous = anchor_id;
    let mut captions = vec![anchor.attachment_caption().to_owned()];
    let mut query = conn.prepare(
        "SELECT i.payload_json, e.value, i.media_group_id FROM incoming_updates i
         JOIN bot_state e ON e.key='stop_input_epoch:'||i.update_id
         WHERE i.update_id=?1 AND i.status IN ('received','handled')",
    )?;
    for id in &source.telegram_album_members {
        if *id <= previous {
            return Ok(false);
        }
        previous = *id;
        let retained: Option<(String, String, Option<String>)> = query
            .query_row([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .optional()?;
        let Some((raw, member_epoch, group)) = retained else {
            return Ok(false);
        };
        let member = crate::telegram::Update::from_journal(&raw, group)?;
        if member_epoch != epoch || !compatible_album_member(&member, anchor, source.human_id) {
            return Ok(false);
        }
        captions.push(
            member
                .message
                .expect("validated album member")
                .attachment_caption()
                .to_owned(),
        );
    }
    Ok(album_text(captions.iter().map(String::as_str)) == source.text)
}

/// SQL condition: the original `w`, captured after the Antigravity quota
/// refusal `r`, still waits behind it: it is queued (bound to a turn being
/// prepared or not), or it joined `r`'s own continuation turn. Such a message
/// was never acted on apart from that continuation, so it is not direction
/// that supersedes the refusal. This one decision holds through the claim,
/// the continuation's preparation and its exposure; which waiting texts fit a
/// prompt is decided only by batch membership and its budget.
pub(super) fn agy_behind_refusal(w: &str, r: &str) -> String {
    format!(
        "(json_extract({r}.doc,'$.target_execution.harness')='antigravity'
          AND json_extract({w}.doc,'$.target_execution.harness')='antigravity'
          AND {w}.sequence>{r}.sequence
          AND ({w}.phase='queued'
            OR json_extract({w}.doc,'$.local_turn')=(SELECT json_extract(wc.doc,'$.local_turn')
                FROM interaction_instructions wc
                WHERE wc.id=json_extract({r}.doc,'$.quota_recovery.claim'))))"
    )
}

/// SQL condition: the Antigravity quota refusal `r` still owes its one
/// continuation. Before the claim, while another capacity check may be
/// scheduled (fewer than 24) or the last check may still finish and claim
/// (its 30-second claim window); after the claim, until the continuation turn
/// settles. A Stop, a retired continuation or an original sent apart from it
/// ends it.
fn agy_refusal_pending(r: &str) -> String {
    let behind = agy_behind_refusal("rx", r);
    format!(
        "({r}.phase='rejected'
          AND json_extract({r}.doc,'$.target_execution.harness')='antigravity'
          AND json_extract({r}.doc,'$.quota_recovery.profile') IS NOT NULL
          AND coalesce(json_extract({r}.doc,'$.subscription_limit.resets_at'),0)
              >CAST(strftime('%s','now') AS INTEGER)-86400
          AND ((json_extract({r}.doc,'$.quota_recovery.claim') IS NULL
                AND (coalesce(json_extract({r}.doc,'$.quota_recovery.probes'),0)<24
                  OR coalesce(json_extract({r}.doc,'$.quota_recovery.last_probe'),0)
                     >=CAST(strftime('%s','now') AS INTEGER)-30))
            OR EXISTS(SELECT 1 FROM interaction_instructions rc
                WHERE rc.id=json_extract({r}.doc,'$.quota_recovery.claim')
                  AND rc.phase IN ('queued','submitting','steering')))
          AND NOT EXISTS(SELECT 1 FROM interaction_instructions rx
              JOIN interaction_sources rs ON rs.id=rx.input_id
              WHERE rx.session_id={r}.session_id AND rx.sequence>{r}.sequence
                AND (rs.channel='conversation' OR rs.channel LIKE 'telegram:%')
                AND NOT EXISTS(SELECT 1 FROM interaction_session_authors ra WHERE ra.input_id=rs.id)
                AND rx.phase IN ('submitting','steering','accepted','uncertain')
                AND NOT {behind}))"
    )
}

/// SQL condition: the queued, unbound instruction `w` is a paired human
/// original of an Antigravity topic whose quota refusal still owes its
/// continuation. It is held from dispatch so it joins that continuation (or,
/// past the budget, the turn after it) instead of being refused on its own.
pub(super) fn agy_quota_held(w: &str) -> String {
    format!(
        "({w}.phase='queued' AND json_extract({w}.doc,'$.local_turn') IS NULL
         AND json_extract({w}.doc,'$.target_execution.harness')='antigravity'
         AND EXISTS(SELECT 1 FROM interaction_sources ws WHERE ws.id={w}.input_id
             AND (ws.channel='conversation' OR ws.channel LIKE 'telegram:%')
             AND NOT EXISTS(SELECT 1 FROM interaction_session_authors wa WHERE wa.input_id=ws.id))
         AND EXISTS(SELECT 1 FROM interaction_instructions wr
             WHERE wr.session_id={w}.session_id AND wr.sequence<{w}.sequence
               AND {pending}))",
        pending = agy_refusal_pending("wr")
    )
}

/// A joined original whose turn was refused before any work, or never
/// submitted, returns to the queue unbound, as if it had never joined: its
/// own text, attribution and place in the order are unchanged.
fn requeue_joined_on(tx: &Connection, joined: &Instruction) -> Result<()> {
    let mut queued = joined.clone();
    queued.phase = Phase::Queued;
    queued.local_turn = None;
    queued.native_thread = None;
    queued.native_turn = None;
    queued.native_input_accepted = false;
    tx.execute(
        "UPDATE interaction_instructions SET phase='queued',doc=?2
         WHERE id=?1 AND phase IN ('queued','submitting')",
        params![joined.id, serde_json::to_string(&queued)?],
    )?;
    Ok(())
}

/// The sequence after which the messages that may join `root`'s turn were
/// captured: the root's own for a joinable original, the refused original's
/// for the continuation of an Antigravity quota refusal.
fn agy_batch_after_on(tx: &Connection, root: &Instruction) -> Result<Option<i64>> {
    if agy_batch_member_on(tx, root)? {
        return Ok(Some(tx.query_row(
            "SELECT sequence FROM interaction_instructions WHERE id=?1",
            [&root.id],
            |row| row.get(0),
        )?));
    }
    if !root
        .target_execution
        .as_ref()
        .is_some_and(|binding| binding.harness == Harness::Antigravity)
    {
        return Ok(None);
    }
    let Some(author) = super::session_requests::author_on(tx, &root.input_id)? else {
        return Ok(None);
    };
    let Some(original) = author["original_instruction"]
        .as_str()
        .filter(|_| author["kind"] == "quota_recovery")
    else {
        return Ok(None);
    };
    Ok(tx
        .query_row(
            "SELECT sequence FROM interaction_instructions WHERE id=?1 AND session_id=?2",
            params![original, root.target_session],
            |row| row.get(0),
        )
        .optional()?)
}

/// Antigravity has no safe point to take a message into a running turn, so
/// the paired human's direct Telegram messages that queued behind it join the
/// next turn's prompt together, in capture order, as Codex and Claude take
/// them by steering at that turn's start. The budget bounds that prompt.
const AGY_BATCH_BUDGET: usize = 12 * 1024;

/// A plain direct Telegram text original of the paired human in its own
/// Antigravity topic: no files, album, voice, forward, Tribu source, command
/// or session author. Only such originals go together in one prompt.
fn agy_batch_member_on(conn: &Connection, input: &Instruction) -> Result<bool> {
    if !input
        .target_execution
        .as_ref()
        .is_some_and(|binding| binding.harness == Harness::Antigravity)
        || input.text.trim().is_empty()
        || input.text.trim_start().starts_with('/')
    {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_instructions i
         JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2
         JOIN incoming_updates tg ON tg.update_id=s.update_id
         WHERE i.id=?1 AND s.channel LIKE 'telegram:%'
           AND s.origin_chat=?3 AND s.origin_thread=?4 AND s.origin_message IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM interaction_session_authors a WHERE a.input_id=s.id)
           AND json_type(s.doc,'$.tribu_source') IS NULL
           AND json_type(s.doc,'$.transcription') IS NULL
           AND coalesce(json_array_length(s.doc,'$.telegram_files'),0)=0
           AND coalesce(json_array_length(s.doc,'$.telegram_album_members'),0)=0
           AND tg.forwarded_origin_json IS NULL AND tg.legacy_forward_context_json IS NULL
           AND json_valid(tg.payload_json)
           AND json_extract(tg.payload_json,'$.message.from.id')=?2
           AND coalesce(json_extract(tg.payload_json,'$.message.from.is_bot'),0)=0)",
        params![
            input.id,
            input.human_id,
            input.target.chat_id,
            input.target.thread_id
        ],
        |row| row.get(0),
    )?)
}

/// Bind to the Antigravity turn `local` of `root` the paired human's later
/// queued originals of the same topic, route and Stop generation, in capture
/// order. The first one that cannot join (a file, a command, another route)
/// ends the batch so no message overtakes an earlier one.
fn bind_agy_batch_on(tx: &Connection, root: &Instruction, local: i64, writer: &str) -> Result<()> {
    let Some(after) = agy_batch_after_on(tx, root)? else {
        return Ok(());
    };
    let ids = tx
        .prepare(
            "SELECT i.id FROM interaction_instructions i
             JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2
             WHERE i.session_id=?1 AND i.phase='queued' AND i.id<>?3
               AND json_extract(i.doc,'$.local_turn') IS NULL
               AND i.sequence>?4
             ORDER BY i.sequence",
        )?
        .query_map(
            params![root.target_session, root.human_id, root.id, after],
            |row| row.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut size = root.text.len();
    for id in ids {
        let Some(next) = super::interaction::instruction_on(tx, &id, root.human_id)? else {
            break;
        };
        size += next.text.len();
        if size > AGY_BATCH_BUDGET
            || next.target != root.target
            || next.target_execution != root.target_execution
            || next.admission_epoch.is_none()
            || next.admission_epoch != root.admission_epoch
            || !agy_batch_member_on(tx, &next)?
            || !current_on(tx, &next, writer)?
            || super::session_requests::acknowledgements::exists_on(tx, &next.id)?
        {
            break;
        }
        super::interaction::transport_on(tx, &next.id, root.human_id, local, Phase::Queued, None)?;
    }
    Ok(())
}

/// The originals that joined `root`'s Antigravity turn `local`, in capture
/// order, whatever their phase.
fn agy_batch_on(conn: &Connection, root: &Instruction, local: i64) -> Result<Vec<Instruction>> {
    if !root
        .target_execution
        .as_ref()
        .is_some_and(|binding| binding.harness == Harness::Antigravity)
    {
        return Ok(Vec::new());
    }
    let ids = conn
        .prepare(
            "SELECT i.id FROM interaction_instructions i
             JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2
             WHERE i.session_id=?1 AND i.id<>?3 AND json_extract(i.doc,'$.local_turn')=?4
             ORDER BY i.sequence",
        )?
        .query_map(
            params![root.target_session, root.human_id, root.id, local],
            |row| row.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ids.into_iter()
        .map(|id| {
            super::interaction::instruction_on(conn, &id, root.human_id)?
                .context("Joined original missing")
        })
        .collect()
}

/// Whether a joined original can follow its root from `joined` to `root`.
fn joins_settlement(joined: Phase, root: Phase) -> bool {
    joined != root
        && matches!(
            (joined, root),
            (Phase::Queued, Phase::Cancelled)
                | (
                    Phase::Submitting,
                    Phase::Accepted | Phase::Uncertain | Phase::Cancelled
                )
        )
}

fn telegram_forward_on(conn: &Connection, source: &SourceInput) -> Result<Option<Value>> {
    let Some(update) = source
        .update_id
        .filter(|_| source.channel.starts_with("telegram:"))
    else {
        return Ok(None);
    };
    let retained: Option<String> = conn
        .query_row(
            "SELECT coalesce(forwarded_origin_json,legacy_forward_context_json) FROM incoming_updates
         WHERE update_id=?1 AND (forwarded_origin_json IS NOT NULL OR legacy_forward_context_json IS NOT NULL)",
            [update],
            |row| row.get(0),
        )
        .optional()?;
    retained
        .map(|raw| serde_json::from_str(&raw).map_err(Into::into))
        .transpose()
}

fn telegram_original_epoch_on(
    conn: &Connection,
    source: &SourceInput,
    target: SessionKey,
    accepted_parent: Option<(i64, &str, &str)>,
    allow_forwarded: bool,
) -> Result<Option<String>> {
    let Some(update) = source.update_id else {
        return Ok(None);
    };
    // Match the exact Telegram original. A cross-topic route additionally
    // requires retained native acceptance in the owned source conversation.
    if source.event_id != update.to_string()
        || source.tribu_source.is_some()
        || source.origin.chat_id != target.chat_id
        || source.text.len() > 16 * 1024
    {
        return Ok(None);
    }
    type RetainedTelegramUpdate = (String, String, String, Option<i64>, Option<String>);
    let retained: Option<RetainedTelegramUpdate> = conn
        .query_row(
            "SELECT i.payload_json, e.value, i.status, i.turn_id, i.media_group_id FROM incoming_updates i
         JOIN bot_state e ON e.key='stop_input_epoch:'||i.update_id
         JOIN bot_state b ON b.key='telegram_identity'
         WHERE i.update_id=?1
           AND ?2='telegram:'||json_extract(b.value,'$.id')",
            params![update, source.channel],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let Some((raw, epoch, status, retained_turn, group)) = retained else {
        return Ok(None);
    };
    let original = crate::telegram::Update::from_journal(&raw, group)?;
    let forwarded = allow_forwarded
        && source.origin.thread_id == target.thread_id
        && telegram_forward_on(conn, source)?.is_some();
    let matching_voice = if let Some(proof) = &source.transcription {
        source.origin.thread_id == target.thread_id
            && crate::voice::original_clip_matches(&source.telegram_files, &proof.audio_sha256)
            && original.direct_human_attachment
            && super::voice::portable_generation_matches_on(conn, update, target, source.human_id)?
            && super::voice::content_on(conn, &original, source.human_id).is_ok_and(
                |(text, observed)| text == source.text && observed.as_ref() == Some(proof),
            )
    } else {
        false
    };
    // A committed voice clip's only file is its own retained original,
    // matched with the transcript proof above; it is never an album.
    let matching_album = if source.transcription.is_some() {
        source.telegram_album_members.is_empty()
    } else if !source.telegram_files.is_empty() {
        match original.message.as_ref() {
            Some(anchor) => telegram_album_matches_on(conn, source, update, anchor, &epoch)?,
            None => false,
        }
    } else {
        source.telegram_album_members.is_empty()
    };
    let matching = matching_album
        && original.update_id == update
        && original.message.is_some_and(|message| {
            Some(message.message_id) == source.origin.message_id
                && message.chat.id == target.chat_id
                && message.message_thread_id == Some(source.origin.thread_id)
                && message
                    .from
                    .as_ref()
                    .is_some_and(|user| user.id == source.human_id && !user.is_bot)
                && if source.transcription.is_some() {
                    matching_voice
                } else if source.telegram_files.is_empty() {
                    message.text.as_deref() == Some(source.text.as_str())
                        && ((forwarded && !message.has_own_attachment())
                            || (original.direct_human_text && message.is_text_only()))
                } else {
                    (original.direct_human_attachment || forwarded)
                        && source.origin.thread_id == target.thread_id
                        && message.has_own_attachment()
                }
        });
    if !matching {
        return Ok(None);
    }
    if source.origin.thread_id == target.thread_id {
        let accepted_parent = if let Some((local, thread, turn)) = accepted_parent
            && Some(local) == retained_turn
        {
            match status.as_str() {
                "started" | "settled" => true,
                // Reattaching a collector can leave the Telegram transport
                // uncertain after native input acceptance was already retained.
                "undetermined" => conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM native_input_receipts
                     WHERE update_id=?1 AND native_thread=?2 AND native_turn=?3)",
                    params![update, thread, turn],
                    |row| row.get(0),
                )?,
                _ => false,
            }
        } else {
            false
        };
        return Ok(
            (matches!(status.as_str(), "processing" | "handled") || accepted_parent)
                .then_some(epoch),
        );
    }
    let origin = SessionKey::new(source.origin.chat_id, Some(source.origin.thread_id));
    let native: Option<String> = conn
        .query_row(
            "SELECT codex_thread_id FROM sessions WHERE chat_id=?1 AND thread_id=?2
             AND creator_user_id=?3 AND force_fresh_thread=0",
            params![origin.chat_id, origin.thread_id, source.human_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let Some(native) = native else {
        return Ok(None);
    };
    let accepted =
        super::dialogue::entry_inputs_on(conn, origin, source.human_id, &native, Some(update))?;
    Ok((!accepted.is_empty()).then_some(epoch))
}

pub(super) fn current_on(conn: &Connection, input: &Instruction, writer: &str) -> Result<bool> {
    Ok(source_admitted_on(conn, input, writer)?
        && receiving_binding_current_on(conn, input, writer)?)
}

/// Current admission for an original the rollout fence deferred. A portable
/// original keeps its receiving-binding check; a Codex original (or one with
/// no selected execution) has no receiving body, so its writer binding decides.
pub(super) fn deferred_original_current_on(
    conn: &Connection,
    input: &Instruction,
    writer: &str,
) -> Result<bool> {
    if input
        .target_execution
        .as_ref()
        .is_some_and(|binding| binding.harness.is_portable())
    {
        return current_on(conn, input, writer);
    }
    Ok(source_admitted_on(conn, input, writer)? && writer_binding_current_on(conn, input, writer)?)
}

/// Source and channel admission shared by every routed original.
fn source_admitted_on(conn: &Connection, input: &Instruction, writer: &str) -> Result<bool> {
    if super::session_archive::session_archived_on(conn, input.target_session)? {
        return Ok(false);
    }
    let source = super::routing::source_on(conn, &input.id, input.human_id)?;
    let allowed = if source.channel == "conversation" {
        source.tribu_source.is_none()
            && source.update_id.is_none()
            && super::dialogue::dispatched_source_on(conn, &input.id, input.human_id, writer)?
    } else if source.channel == "local-quota-recovery" {
        let author = super::session_requests::author_on(conn, &input.input_id)?;
        match author {
            Some(author) => quota_continuation_allowed_on(conn, input, &author)?,
            None => false,
        }
    } else if source.channel == super::rollout_continuation::ROLLOUT_CHANNEL {
        match super::session_requests::author_on(conn, &input.input_id)? {
            Some(author) => {
                super::rollout_continuation::continuation_allowed_on(conn, input, &author)?
            }
            None => false,
        }
    } else if source.channel == super::gateway_goals::GOAL_CHANNEL {
        match super::session_requests::author_on(conn, &input.input_id)? {
            Some(author) => super::gateway_goals::continuation_allowed_on(conn, input, &author)?,
            None => false,
        }
    } else if source.channel == super::late_originals::LATE_CHANNEL {
        match super::session_requests::author_on(conn, &input.input_id)? {
            Some(author) => super::late_originals::late_packet_allowed_on(conn, input, &author)?,
            None => false,
        }
    } else if source.channel == super::FLAG_RETURN_CHANNEL {
        super::session_requests::author_on(conn, &input.input_id)?
            .is_some_and(|author| author["kind"] == "attention_return")
            && super::session_requests::session_input_allowed_on(conn, &input.id, input.human_id)?
    } else if matches!(
        source.channel.as_str(),
        "local-session" | "local-session-result"
    ) {
        let expected = if source.channel == "local-session" {
            "session_request"
        } else {
            "session_result"
        };
        super::session_requests::author_on(conn, &input.input_id)?
            .is_some_and(|value| value["kind"] == expected)
            && super::session_requests::session_input_allowed_on(conn, &input.id, input.human_id)?
    } else {
        telegram_original_epoch(conn, &source, input.target)?
            .as_ref()
            .is_some_and(|epoch| Some(epoch) == input.admission_epoch.as_ref())
    };
    Ok(allowed)
}

pub(super) fn handoff_current_on(
    conn: &Connection,
    input: &Instruction,
    writer: &str,
) -> Result<bool> {
    if input
        .target_execution
        .as_ref()
        .is_none_or(|binding| binding.harness != Harness::Codex)
    {
        return current_on(conn, input, writer);
    }
    Ok(
        super::routing::source_on(conn, &input.id, input.human_id)?.channel == "local-session"
            && super::session_requests::session_input_allowed_on(conn, &input.id, input.human_id)?
            && paired_host_access_on(conn, input)?
            && writer_binding_current_on(conn, input, writer)?,
    )
}

fn receiving_binding_current_on(
    conn: &Connection,
    input: &Instruction,
    writer: &str,
) -> Result<bool> {
    Ok(input
        .target_execution
        .as_ref()
        .is_some_and(|binding| binding.harness.is_portable())
        && writer_binding_current_on(conn, input, writer)?)
}

fn writer_binding_current_on(conn: &Connection, input: &Instruction, writer: &str) -> Result<bool> {
    Ok(super::interaction::target_execution_allowed_on(conn, input)?
        && input.admission_epoch.as_deref()
            == Some(super::stopping::admission_epoch_on(conn, input.target)?.as_str())
        && !super::stopping::fenced_on(conn, input.target)?
        && !super::maintenance_writer_held_on(conn, input.target)?
        && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?1)",
            [writer],
            |row| row.get::<_, bool>(0),
        )?)
}

fn paired_host_access_on(conn: &Connection, input: &Instruction) -> Result<bool> {
    let source = super::routing::source_on(conn, &input.id, input.human_id)?;
    match source.channel.as_str() {
        "conversation" => {
            Ok(
                super::conversation_inputs::read_on(conn, &source.event_id, input.human_id)?
                    .paired_actor,
            )
        }
        "local-session" => super::session_requests::paired_request_parent_on(conn, input),
        "local-session-result" => super::session_requests::paired_result_parent_on(conn, input),
        _ => Ok(true),
    }
}

fn authored_claude_goal_clear_on(conn: &Connection, input: &Instruction) -> Result<bool> {
    Ok(
        crate::interaction::ClaudeGoalClear::from_command(&input.text).is_some()
            && super::session_requests::author_on(conn, &input.input_id)?.is_some_and(|author| {
                author["kind"] == "session_request" && author["claude_goal"] == true
            })
            && super::session_requests::paired_request_parent_on(conn, input)?,
    )
}

fn live_claude_goal_clear_allowed_on(conn: &Connection, input: &Instruction) -> Result<bool> {
    if super::session_requests::author_on(conn, &input.input_id)?.is_none() {
        paired_host_access_on(conn, input)
    } else {
        authored_claude_goal_clear_on(conn, input)
    }
}

pub(super) fn controller_parent_eligible_steer_on(
    conn: &Connection,
    input: &Instruction,
    instance: &str,
) -> Result<bool> {
    Ok(
        super::session_requests::author_on(conn, &input.input_id)?.is_none()
            && paired_host_access_on(conn, input)?
            && current_on(conn, input, instance)?,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn controller_parent_on(
    conn: &Connection,
    parent: &Instruction,
    caller: SessionKey,
    human: i64,
    native: &str,
    turn: &str,
    local: i64,
    instance: &str,
) -> Result<bool> {
    let Some(harness) = parent.target_execution.as_ref().map(|value| value.harness) else {
        return Ok(false);
    };
    if parent.id != turn
        || parent.target != caller
        || parent.human_id != human
        || parent.phase != Phase::Submitting
        || parent.local_turn != Some(local)
        || parent.native_thread.as_deref() != Some(native)
        || !matches!(
            harness,
            Harness::Claude | Harness::Antigravity | Harness::Qwen | Harness::MiniMax
        )
        || (harness != Harness::Claude
            && (!parent.native_input_accepted || !paired_host_access_on(conn, parent)?))
        || !super::session_requests::controller_parent_eligible_on(conn, human, parent)?
        || !current_on(conn, parent, instance)?
    {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM turns t JOIN sessions s ON s.id=t.session_id
         JOIN users u ON u.tg_user_id=s.creator_user_id
         JOIN conversation_entry_generations g ON g.session_id=s.id
         JOIN interaction_instructions i ON i.session_id=s.id
         WHERE t.id=?1 AND t.session_id=?2 AND t.from_user_id=?3 AND s.creator_user_id=?3
           AND u.allowed=1 AND t.native_thread_id=?4 AND t.execution_harness=?7
           AND (?7='claude' OR (?7='antigravity' AND t.execution_native_scope LIKE 'agy-cli/%')
                OR (?7 IN ('qwen','minimax') AND t.execution_native_scope LIKE (?7||'-acp/%')))
           AND t.execution_generation=g.generation AND t.status='running'
           AND i.id=?5 AND i.instance_id=?6 AND i.phase='submitting')",
        params![
            local,
            parent.target_session,
            human,
            native,
            turn,
            instance,
            harness.name()
        ],
        |row| row.get(0),
    )?)
}

pub(super) fn recover_on(conn: &Connection, writer: &str, recover_resident: bool) -> Result<()> {
    conn.execute(
        "UPDATE turns SET status='failed',completed_at=?2 WHERE status='running'
        AND execution_harness<>'codex' AND (NOT ?3 OR resident_attempt IS NULL) AND id IN (SELECT json_extract(doc,'$.local_turn')
        FROM interaction_instructions WHERE instance_id<>?1 AND phase IN ('queued','submitting','cancelled'))",
        params![writer, now_string(), recover_resident],
    )?;
    conn.execute("UPDATE sessions SET busy=0 WHERE busy=1 AND id IN (
        SELECT i.session_id FROM interaction_instructions i JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn')
        WHERE i.instance_id<>?1 AND i.phase IN ('queued','submitting','cancelled') AND t.execution_harness<>'codex')
        AND NOT EXISTS(SELECT 1 FROM turns WHERE session_id=sessions.id AND status='running')",[writer])?;
    Ok(())
}

#[cfg(test)]
pub(super) fn claude_quoted_seed_on(
    conn: &Connection,
    original: &super::ConversationInput,
    reference: &super::conversation_routing::ConversationReply,
    target: SessionKey,
) -> Result<Option<Value>> {
    claude_quoted_seed_for(conn, original, reference, target, None)
}

/// The quoted seed as the quoting instruction sees it. A reply that amends the
/// request whose result it quotes must not invalidate its own quote.
pub(super) fn claude_quoted_seed_for(
    conn: &Connection,
    original: &super::ConversationInput,
    reference: &super::conversation_routing::ConversationReply,
    target: SessionKey,
    quoting: Option<&str>,
) -> Result<Option<Value>> {
    if !reference.portable_quote_candidate() {
        return Ok(None);
    }
    let source = match quoting {
        Some(quoting) => super::presentation::quoted_source_on(
            conn,
            original.human,
            original.entry,
            &reference.source,
            quoting,
        )?,
        None => {
            super::presentation::source_on(conn, original.human, original.entry, &reference.source)?
        }
    };
    let Some(source) = source else {
        return Ok(None);
    };
    let Some(assistant) = source["text"]
        .as_str()
        .filter(|text| !text.trim().is_empty())
    else {
        return Ok(None);
    };
    // An older captured input may have only a presentation revision. A
    // capture-time text digest survives status changes without substituting text.
    let same_original = match original.reply_text_sha256.as_deref() {
        Some(hash) => source["text_sha256"].as_str() == Some(hash),
        None => !reference.context_only && source["revision"] == reference.revision,
    };
    if !same_original || source["kind"] != "worker_result" || source["target"] != json!(target) {
        return Ok(None);
    }
    if reference.source.starts_with("native:")
        && (source["native_binding_current"] != true
            || !conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM turns t
                 JOIN conversation_entry_generations g ON g.session_id=t.session_id
                 WHERE t.id=?1 AND t.status='completed' AND t.execution_generation=g.generation)",
                [source["local_turn"].as_i64()],
                |row| row.get::<_, bool>(0),
            )?)
    {
        return Ok(None);
    }
    let seed = json!({
        "source":reference.source,
        "revision":reference.revision,
        "assistant":assistant
    });
    Ok((serde_json::to_vec(&seed)?.len() <= 12 * 1024).then_some(seed))
}

pub(super) struct TelegramReply {
    pub message_id: i64,
    textless_bot_reference: bool,
}

pub(super) fn telegram_reply_on(
    conn: &Connection,
    source: &SourceInput,
) -> Result<Option<TelegramReply>> {
    let Some(bot) = source.channel.strip_prefix("telegram:") else {
        return Ok(None);
    };
    let (Some(update), Some(message)) = (source.update_id, source.origin.message_id) else {
        return Ok(None);
    };
    Ok(conn
        .query_row(
            "SELECT json_extract(payload_json,'$.message.reply_to_message.message_id'),
                coalesce(json_extract(payload_json,'$.message.reply_to_message.from.is_bot')=1
                    AND json_extract(payload_json,'$.message.reply_to_message.from.id')=?6
                    AND json_extract(payload_json,'$.message.reply_to_message.text') IS NULL
                    AND json_extract(payload_json,'$.message.reply_to_message.caption') IS NULL
                    AND json_extract(payload_json,'$.message.reply_to_message.sticker') IS NULL,0)
         FROM incoming_updates WHERE update_id=?1
           AND json_extract(payload_json,'$.message.message_id')=?2
           AND json_extract(payload_json,'$.message.chat.id')=?3
           AND json_extract(payload_json,'$.message.message_thread_id')=?4
           AND json_extract(payload_json,'$.message.from.id')=?5
           AND json_type(payload_json,'$.message.reply_to_message.message_id')='integer'",
            params![
                update,
                message,
                source.origin.chat_id,
                source.origin.thread_id,
                source.human_id,
                bot.parse::<i64>().ok()
            ],
            |row| {
                Ok(TelegramReply {
                    message_id: row.get(0)?,
                    textless_bot_reference: row.get(1)?,
                })
            },
        )
        .optional()?)
}

#[derive(Debug, PartialEq)]
pub(super) enum TelegramQuote {
    Unrelated,
    Unavailable,
    Selected(Value),
}

pub(super) fn claude_telegram_quote_on(
    conn: &Connection,
    source: &SourceInput,
    target: SessionKey,
    message: i64,
) -> Result<TelegramQuote> {
    let mut results = conn.prepare(
        "WITH receipts AS (
            SELECT d.result_id AS id, instr(p.text,?7)=0 AS answer
            FROM interaction_delivery_parts p
            JOIN interaction_public_deliveries d ON d.id=p.delivery_id
            WHERE p.message_id=?1 AND d.human_id=?2
              AND json_extract(d.doc,'$.origin.chat_id')=?3
              AND json_extract(d.doc,'$.origin.thread_id')=?4
            UNION
            SELECT p.source AS id, (CASE WHEN p.kind='portable_report' THEN p.body=r.body
               ELSE p.phase='sent' AND substr(p.body,-length(r.body))=r.body
                 AND EXISTS(SELECT 1 FROM interaction_public_deliveries d
                     WHERE d.result_id=r.id AND d.human_id=p.human_id)
               END) AS answer FROM topic_publications p
            JOIN topic_publication_parts x ON x.publication=p.id
            JOIN interaction_results r ON r.id=p.source AND r.local_turn=p.local_turn
            JOIN turns t ON t.id=r.local_turn AND (
                t.session_id=p.session_id OR p.kind='portable_entry_exchange')
            JOIN sessions sender ON sender.id=p.session_id
            WHERE x.message_id=?1 AND x.phase='sent'
              AND p.kind IN ('portable_report','portable_topic_exchange','portable_entry_exchange')
              AND p.human_id=?2 AND sender.chat_id=?3 AND sender.thread_id=?4
              AND sender.creator_user_id=?2
         )
         SELECT r.id,r.body,max(receipts.answer)
                AND coalesce(t.execution_generation=g.generation,0) AND t.status='completed'
                AND (r.item_id='final' OR EXISTS (
                   SELECT 1 FROM interaction_native_messages m
                   WHERE m.local_turn=t.id AND m.native_thread=r.native_thread
                     AND m.native_turn=r.native_turn AND m.item_id=r.item_id
                     AND m.phase='final_answer'))
         FROM receipts JOIN interaction_results r ON r.id=receipts.id
         JOIN turns t ON t.id=r.local_turn
         JOIN sessions s ON s.id=t.session_id
         JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
         JOIN conversation_entry_generations g ON g.session_id=s.id
         WHERE t.from_user_id=?2 AND s.creator_user_id=?2 AND s.chat_id=?5 AND s.thread_id=?6
         GROUP BY r.id LIMIT 2",
    )?;
    let mut rows = results.query(params![
        message,
        source.human_id,
        source.origin.chat_id,
        source.origin.thread_id,
        target.chat_id,
        target.thread_id,
        crate::interaction::WITHHELD_RESULT_NOTICE
    ])?;
    let Some(row) = rows.next()? else {
        return Ok(TelegramQuote::Unrelated);
    };
    let id: String = row.get(0)?;
    let assistant: String = row.get(1)?;
    let visible: bool = row.get(2)?;
    if rows.next()?.is_some() || !visible || assistant.trim().is_empty() {
        return Ok(TelegramQuote::Unavailable);
    }
    let revision = format!("{:x}", Sha256::digest(assistant.as_bytes()));
    let seed = json!({"source":format!("telegram-result:{id}"),"revision":revision,
                      "assistant":assistant});
    if serde_json::to_vec(&seed)?.len() > 12 * 1024 {
        return Ok(TelegramQuote::Unavailable);
    }
    Ok(TelegramQuote::Selected(seed))
}

// This is carried only as historical context after a cold continuation.
fn claude_interruption_on(conn: &Connection, local: i64, body: &Value) -> Result<Option<Value>> {
    let previous: Option<(i64, String)> = conn.query_row(
        "WITH previous AS (
            SELECT prior.id, prior.session_id, prior.from_user_id, prior.status
            FROM turns active
            JOIN sessions owner ON owner.id=active.session_id AND owner.creator_user_id=active.from_user_id
            JOIN users human ON human.tg_user_id=owner.creator_user_id AND human.allowed=1
            JOIN conversation_entry_generations g ON g.session_id=active.session_id
            JOIN turns prior ON prior.session_id=active.session_id AND prior.from_user_id=active.from_user_id
            WHERE active.id=?1 AND active.status='running' AND active.execution_generation=g.generation
              AND prior.id<active.id AND prior.execution_generation=g.generation
              AND prior.execution_harness='claude' AND prior.native_thread_id IS NOT NULL
              AND json_extract(prior.execution_body,'$.beingRef')=json_extract(?2,'$.beingRef')
              AND json_extract(prior.execution_body,'$.embodimentId')=json_extract(?2,'$.embodimentId')
              AND json_extract(prior.execution_body,'$.incarnationId')=json_extract(?2,'$.incarnationId')
              AND NOT EXISTS (
                  SELECT 1 FROM bot_state rejected_root
                  JOIN interaction_instructions rejected
                    ON rejected.id=json_extract(rejected_root.value,'$')
                  WHERE rejected_root.key='execution_root:'||prior.id
                    AND rejected.session_id=prior.session_id AND rejected.phase='rejected'
                    AND json_extract(rejected.doc,'$.local_turn')=prior.id
                    AND COALESCE(json_extract(rejected.doc,'$.native_input_accepted'),0)=0
                    AND json_extract(rejected.doc,'$.native_turn') IS NULL
                    AND json_type(rejected.doc,'$.subscription_limit')='object'
              )
            ORDER BY prior.id DESC LIMIT 1
         )
         SELECT p.id,json_extract(x.doc,'$.text') FROM previous p
         JOIN sessions owner ON owner.id=p.session_id
         JOIN bot_state root ON root.key='execution_root:'||p.id
         JOIN interaction_instructions i ON i.id=json_extract(root.value,'$')
              AND i.session_id=p.session_id AND i.phase='uncertain'
         JOIN interaction_sources x ON x.id=i.input_id AND x.human_id=p.from_user_id
         WHERE p.status='failed' AND json_extract(i.doc,'$.local_turn')=p.id
           AND x.origin_chat=owner.chat_id
           AND NOT EXISTS (SELECT 1 FROM interaction_session_authors a WHERE a.input_id=x.id)
           AND ((x.channel LIKE 'telegram:%' AND x.origin_thread=owner.thread_id)
             OR (x.channel='conversation' AND EXISTS (
                SELECT 1 FROM conversation_inputs original WHERE original.id=x.event_id
                  AND original.human_id=p.from_user_id AND original.retired=0
                  AND json_extract(original.doc,'$.paired_actor')=1)))
           AND length(CAST(json_extract(x.doc,'$.text') AS BLOB)) BETWEEN 1 AND 16384",
        params![local, body.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?;
    Ok(previous.map(|(turn, human)| json!({"turn":turn,"human":human})))
}

fn claude_history_seed_on(conn: &Connection, local: i64, body: &Value) -> Result<Option<Value>> {
    owned_history_seed_on(conn, local, body, false, None)
}

fn numbered_history_references(text: &str) -> impl Iterator<Item = &str> {
    static REFERENCE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\b(?:\p{L}[\p{L}\p{N}_-]{2,40}[ \t]+v[0-9]{1,6}(?:\.[0-9]{1,4}){0,2}|\p{L}[\p{L}_-]{2,32}[ \t]+\p{L}[\p{L}_-]{2,32}[ \t]+[0-9]{1,5})\b",
        )
        .expect("valid numbered topic history reference")
    });
    REFERENCE
        .find_iter(text)
        .filter(move |matched| {
            matched.len() <= 256
                && !text[matched.end()..]
                    .strip_prefix('.')
                    .and_then(|tail| tail.as_bytes().first())
                    .is_some_and(u8::is_ascii_digit)
        })
        .map(|matched| matched.as_str())
}

fn claude_history_for_input_on(
    conn: &Connection,
    local: i64,
    body: &Value,
    text: &str,
) -> Result<Option<Value>> {
    let mut references = numbered_history_references(text);
    if let Some(reference) = references.next()
        && references.all(|other| other.eq_ignore_ascii_case(reference))
    {
        let found = owned_history_seed_on(conn, local, body, false, Some(reference))?
            .context("Owned history unavailable")?;
        let exchanges = found["exchanges"]
            .as_array()
            .context("Invalid topic history")?;
        let mut compatible: Vec<_> = exchanges
            .iter()
            .filter(|exchange| {
                exchange["harness"] != "claude"
                    || exchange["nativeThread"]
                        .as_str()
                        .is_some_and(|id| Uuid::parse_str(id).is_ok_and(|u| u.to_string() == id))
            })
            .collect();
        compatible.sort_by_key(|exchange| exchange["turn"].as_i64());
        if !compatible.is_empty() {
            let seed = json!({"exchanges":compatible,"matchedReference":reference});
            if serde_json::to_vec(&seed)?.len() <= 12 * 1024 {
                return Ok(Some(seed));
            }
        }
    }
    claude_history_seed_on(conn, local, body)
}

fn history_terms(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|term| term.chars().count() >= 4)
}

const HISTORY_FOLLOWUP_LABEL: &str = "\n\n[Later paired input from the same turn]\n";

// A final answer following a live steer belongs to the whole turn. Expose
// that exchange only when every accepted input has a retained paired original.
fn paired_history_followups(
    conn: &Connection,
    local: i64,
    root: &str,
    human: &str,
    assistant_bytes: usize,
) -> Result<Option<Vec<String>>> {
    let native_turn = format!("gateway:claude:{root}");
    let mut query = conn.prepare(
        "WITH members AS (
            SELECT i.input_id,i.id=?2 AS is_root,i.sequence,i.phase
            FROM turns prior JOIN interaction_instructions i ON i.session_id=prior.session_id
            WHERE prior.id=?1 AND json_extract(i.doc,'$.local_turn')=prior.id
              AND ((i.phase='accepted' AND json_extract(i.doc,'$.native_turn')=?3)
                   OR i.phase IN ('uncertain','submitting'))
         )
         SELECT member.is_root, CASE WHEN member.phase='accepted'
                       AND source.human_id=prior.from_user_id
                       AND source.origin_chat=owner.chat_id
                       AND source.origin_thread=owner.thread_id
                       AND json_type(source.doc,'$.text')='text'
                       AND json_type(source.doc,'$.tribu_source') IS NOT 'object'
                       AND NOT EXISTS (SELECT 1 FROM interaction_session_authors author
                           WHERE author.input_id=source.id)
                       AND ((source.channel LIKE 'telegram:%' AND EXISTS (
                           SELECT 1 FROM incoming_updates original
                           WHERE original.update_id=source.update_id AND original.status='handled'
                             AND source.event_id=CAST(original.update_id AS TEXT)
                             AND json_extract(original.payload_json,'$.message.from.id')=prior.from_user_id
                             AND json_extract(original.payload_json,'$.message.chat.id')=owner.chat_id
                             AND coalesce(json_extract(original.payload_json,'$.message.message_thread_id'),0)=owner.thread_id
                             AND (json_extract(original.payload_json,'$.direct_human_text')=1
                               OR json_extract(original.payload_json,'$.direct_human_attachment')=1)
                             AND trim(coalesce(json_extract(original.payload_json,'$.message.text'),
                                               json_extract(original.payload_json,'$.message.caption')),char(9)||char(10)||char(13)||' ')
                                 =json_extract(source.doc,'$.text')))
                        OR (source.channel='conversation' AND EXISTS (
                           SELECT 1 FROM conversation_inputs original
                           WHERE original.id=source.event_id AND original.human_id=prior.from_user_id
                             AND original.session_id=prior.session_id AND original.retired=0
                             AND json_extract(original.doc,'$.paired_actor')=1
                             AND json_extract(original.doc,'$.text')=json_extract(source.doc,'$.text'))))
                    THEN json_extract(source.doc,'$.text') END
         FROM turns prior JOIN sessions owner ON owner.id=prior.session_id
         CROSS JOIN members member
         LEFT JOIN interaction_sources source ON source.id=member.input_id
         WHERE prior.id=?1 AND EXISTS(SELECT 1 FROM members WHERE NOT is_root)
         ORDER BY member.is_root DESC,member.sequence",
    )?;
    let rows = query.query_map(params![local, root, native_turn], |r| {
        Ok((r.get::<_, bool>(0)?, r.get::<_, Option<String>>(1)?))
    })?;
    let mut followups = Vec::new();
    let mut bytes = human.len() + assistant_bytes;
    for (index, row) in rows.enumerate() {
        let (is_root, text) = row?;
        let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
            return Ok(None);
        };
        if index == 0 {
            if !is_root || text != human {
                return Ok(None);
            }
            continue;
        }
        bytes += HISTORY_FOLLOWUP_LABEL.len() + text.len();
        if bytes >= 12 * 1024 {
            return Ok(None);
        }
        followups.push(text);
    }
    Ok(Some(followups))
}

fn owned_history_seed_on(
    conn: &Connection,
    local: i64,
    body: &Value,
    include_only_claude: bool,
    search: Option<&str>,
) -> Result<Option<Value>> {
    owned_history_in_scope_on(conn, local, None, body, include_only_claude, search)
}

fn owned_history_in_scope_on(
    conn: &Connection,
    local: i64,
    selected: Option<(i64, i64)>,
    body: &Value,
    include_only_claude: bool,
    search: Option<&str>,
) -> Result<Option<Value>> {
    let references: std::collections::HashSet<_> = search
        .into_iter()
        .flat_map(numbered_history_references)
        .map(str::to_lowercase)
        .collect();
    let exact_reference =
        search.is_some_and(|text| numbered_history_references(text).next() == Some(text));
    let phrase = search.map(str::to_lowercase);
    let terms: std::collections::HashSet<_> = phrase
        .as_deref()
        .into_iter()
        .flat_map(history_terms)
        .collect();
    let mut query = conn.prepare(
        "WITH anchor AS (
            SELECT current.session_id,current.from_user_id,current.execution_generation,current.id AS before_turn
              FROM turns current WHERE (?5 IS NULL) AND current.id=?1 AND current.status='running'
            UNION ALL
            SELECT s.id,s.creator_user_id,g.generation,NULL
              FROM sessions s JOIN conversation_entry_generations g ON g.session_id=s.id
              WHERE s.id=?5 AND s.creator_user_id=?6
         ), search_window AS (
            SELECT p.id FROM anchor current
            JOIN turns p ON p.session_id=current.session_id AND p.from_user_id=current.from_user_id
            WHERE ?4 IS NOT NULL AND (current.before_turn IS NULL OR p.id<current.before_turn) AND p.status='completed'
              AND p.execution_generation=current.execution_generation
            ORDER BY p.id DESC LIMIT 192
         ), owned AS MATERIALIZED (
            SELECT p.id,p.session_id,p.from_user_id,p.native_thread_id,p.execution_harness,
                   owner.chat_id,owner.thread_id,p.prompt
            FROM anchor current
            JOIN conversation_entry_generations g ON g.session_id=current.session_id
            JOIN sessions owner ON owner.id=current.session_id AND owner.creator_user_id=current.from_user_id
            JOIN users human ON human.tg_user_id=owner.creator_user_id AND human.allowed=1
            JOIN turns p ON p.session_id=current.session_id AND p.from_user_id=current.from_user_id
            WHERE current.execution_generation=g.generation
              AND (current.before_turn IS NULL OR p.id<current.before_turn) AND p.status='completed' AND p.execution_generation=g.generation
              AND (?4 IS NULL OR p.id IN (SELECT id FROM search_window))
              AND ((p.execution_harness='claude'
                    AND json_extract(p.execution_body,'$.beingRef')=json_extract(?2,'$.beingRef')
                    AND json_extract(p.execution_body,'$.embodimentId')=json_extract(?2,'$.embodimentId'))
                OR (NOT ?3 AND p.execution_harness='codex' AND p.native_thread_id=owner.codex_thread_id))
         ), routed AS (
            SELECT prior.id,json_extract(source.doc,'$.text') AS human,result.body AS assistant,
                   prior.execution_harness AS harness, prior.native_thread_id AS native_thread,
                   CASE WHEN prior.execution_harness='claude' AND ?4 IS NOT NULL THEN instruction.id END AS paired_root
            FROM owned prior
            JOIN bot_state root ON root.key='execution_root:'||prior.id
            JOIN interaction_instructions instruction ON instruction.id=json_extract(root.value,'$')
              AND instruction.session_id=prior.session_id AND instruction.phase='accepted'
            JOIN interaction_sources source ON source.id=instruction.input_id AND source.human_id=prior.from_user_id
            JOIN interaction_results result ON result.local_turn=prior.id AND result.native_thread=prior.native_thread_id
            WHERE ((prior.execution_harness='claude'
                    AND result.native_turn='gateway:claude:'||instruction.id AND result.item_id='final'
                    AND (?4 IS NULL OR json_extract(instruction.doc,'$.native_claude_resume_fenced') IS NOT 1)
                    AND (NOT ?3 OR NOT EXISTS (SELECT 1 FROM interaction_instructions sibling
                      WHERE sibling.session_id=prior.session_id AND sibling.id<>instruction.id
                        AND sibling.phase='accepted' AND json_extract(sibling.doc,'$.local_turn')=prior.id
                        AND json_extract(sibling.doc,'$.native_turn')=result.native_turn)))
                OR (prior.execution_harness='codex'
                    AND result.native_turn=json_extract(instruction.doc,'$.native_turn')
                    AND NOT EXISTS (SELECT 1 FROM interaction_instructions sibling
                      WHERE sibling.session_id=prior.session_id AND sibling.id<>instruction.id
                        AND sibling.phase='accepted' AND json_extract(sibling.doc,'$.local_turn')=prior.id
                        AND json_extract(sibling.doc,'$.native_turn')=result.native_turn)
                    AND EXISTS (SELECT 1 FROM interaction_native_messages m
                      WHERE m.local_turn=prior.id AND m.native_thread=result.native_thread
                        AND m.native_turn=result.native_turn AND m.item_id=result.item_id AND m.phase='final_answer')))
              AND source.origin_chat=prior.chat_id
              AND ((source.channel LIKE 'telegram:%' AND source.origin_thread=prior.thread_id)
                OR (source.channel='conversation' AND EXISTS (
                    SELECT 1 FROM conversation_inputs original WHERE original.id=source.event_id
                      AND original.human_id=prior.from_user_id AND original.retired=0
                      AND json_extract(original.doc,'$.paired_actor')=1)))
              AND json_type(source.doc,'$.tribu_source') IS NOT 'object'
              AND json_type(source.doc,'$.text')='text'
         ), direct AS (
            SELECT prior.id,
                   coalesce(json_extract(original.payload_json,'$.message.text'),
                            json_extract(original.payload_json,'$.message.caption')) AS human,
                   native.text AS assistant, prior.execution_harness AS harness, prior.native_thread_id AS native_thread,
                   NULL AS paired_root
            FROM owned prior
            JOIN bot_state root ON root.key='execution_root:'||prior.id AND json_type(root.value,'$')='null'
            JOIN incoming_updates original ON original.turn_id=prior.id AND original.status='settled'
            JOIN native_input_receipts receipt ON receipt.update_id=original.update_id
              AND receipt.native_thread=prior.native_thread_id
            JOIN interaction_native_messages native ON native.local_turn=prior.id
              AND native.native_thread=receipt.native_thread AND native.native_turn=receipt.native_turn
              AND native.phase='final_answer'
            WHERE prior.execution_harness='codex'
              AND (SELECT count(*) FROM native_input_receipts other
                   WHERE other.native_thread=receipt.native_thread AND other.native_turn=receipt.native_turn)=1
              AND (json_extract(original.payload_json,'$.direct_human_text')=1
                OR json_extract(original.payload_json,'$.direct_human_attachment')=1)
              AND trim(coalesce(json_extract(original.payload_json,'$.message.text'),
                                json_extract(original.payload_json,'$.message.caption')),
                       char(9)||char(10)||char(13)||' ')=prior.prompt
              AND NOT EXISTS (SELECT 1 FROM interaction_instructions i WHERE i.session_id=prior.session_id
                AND i.phase='accepted' AND json_extract(i.doc,'$.local_turn')=prior.id
                AND json_extract(i.doc,'$.native_turn')=receipt.native_turn)
              AND json_extract(original.payload_json,'$.message.from.id')=prior.from_user_id
              AND json_extract(original.payload_json,'$.message.chat.id')=prior.chat_id
              AND coalesce(json_extract(original.payload_json,'$.message.message_thread_id'),0)=prior.thread_id
              AND (SELECT count(*) FROM incoming_updates receipts WHERE receipts.turn_id=prior.id)=1
              AND (SELECT count(*) FROM interaction_native_messages finals WHERE finals.local_turn=prior.id
                   AND finals.native_thread=receipt.native_thread AND finals.native_turn=receipt.native_turn
                   AND finals.phase='final_answer')=1
         )
         , ranked AS (
            SELECT *,row_number() OVER (PARTITION BY harness,native_thread ORDER BY id DESC) AS position
            FROM (SELECT * FROM routed UNION ALL SELECT * FROM direct)
            WHERE human IS NOT NULL AND native_thread IS NOT NULL
              AND (?4 IS NULL OR length(CAST(human AS BLOB))+length(CAST(assistant AS BLOB))<12288)
         )
         SELECT id,human,assistant,harness,native_thread,paired_root FROM ranked
         WHERE position=1 OR ?4 IS NOT NULL
         ORDER BY id DESC
         LIMIT (CASE WHEN ?4 IS NULL THEN 3 ELSE 192 END)",
    )?;
    let mut rows = query.query(params![
        local,
        body.to_string(),
        include_only_claude,
        search,
        selected.map(|(topic, _)| topic),
        selected.map(|(_, human)| human),
    ])?;
    let mut candidates = Vec::new();
    while let Some(row) = rows.next()? {
        let turn: i64 = row.get(0)?;
        let mut human: String = row.get(1)?;
        let assistant: String = row.get(2)?;
        let harness: String = row.get(3)?;
        let native_thread: String = row.get(4)?;
        if human.trim().is_empty() || assistant.trim().is_empty() {
            continue;
        }
        let followups = if let Some(root) = row.get::<_, Option<String>>(5)? {
            let Some(followups) =
                paired_history_followups(conn, turn, &root, &human, assistant.len())?
            else {
                continue;
            };
            followups
        } else {
            Vec::new()
        };
        let joined;
        let searchable_human = if followups.is_empty() {
            human.as_str()
        } else {
            joined = std::iter::once(human.as_str())
                .chain(followups.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join("\n");
            &joined
        };
        if !references.is_empty() {
            let candidate_references = numbered_history_references(searchable_human)
                .chain(numbered_history_references(&assistant))
                .map(str::to_lowercase)
                .collect();
            if !references.is_subset(&candidate_references) {
                continue;
            }
        }
        let relevance = if let Some(phrase) = &phrase {
            let human = searchable_human.to_lowercase();
            let assistant = assistant.to_lowercase();
            if human.contains(phrase) {
                3
            } else if assistant.contains(phrase) {
                2
            } else if exact_reference {
                // Complete numbered references were checked above.
                1
            } else {
                let words: std::collections::HashSet<_> = history_terms(&human)
                    .chain(history_terms(&assistant))
                    .collect();
                if terms.len() < 2 || !terms.is_subset(&words) {
                    continue;
                }
                0
            }
        } else {
            0
        };
        for followup in followups {
            human.push_str(HISTORY_FOLLOWUP_LABEL);
            human.push_str(&followup);
        }
        candidates.push((
            relevance,
            turn,
            json!({"turn":turn,"human":human,"assistant":assistant,
                            "harness":harness,"nativeThread":native_thread}),
        ));
    }
    if search.is_some() {
        candidates.sort_by_key(|(relevance, turn, _)| std::cmp::Reverse((*relevance, *turn)));
    }
    let mut exchanges = Vec::new();
    for (_, _, exchange) in candidates {
        exchanges.push(exchange);
        if serde_json::to_vec(&json!({"exchanges":exchanges}))?.len() > 12 * 1024 {
            // Never clip a quotation that could change the meaning of an approval.
            exchanges.pop();
        }
        if exchanges.len() == 3 {
            break;
        }
    }
    if search.is_some() {
        return Ok(Some(json!({"exchanges":exchanges})));
    }
    if exchanges.len() > 1 {
        // Present oldest first while keeping the newest owned exchange in each lineage.
        exchanges.reverse();
        return Ok(Some(json!({"exchanges":exchanges})));
    }
    let Some(mut seed) = exchanges.pop() else {
        return Ok(None);
    };
    if seed["harness"] == "codex" {
        seed.as_object_mut()
            .expect("exchange object")
            .remove("nativeThread");
    } else if seed["nativeThread"]
        .as_str()
        .is_some_and(|id| Uuid::parse_str(id).is_err())
    {
        // Retained older fixtures and non-resumable historical rows remain readable.
        let seed = seed.as_object_mut().expect("exchange object");
        seed.remove("nativeThread");
        seed.remove("harness");
    }
    Ok(Some(seed))
}

fn acp_scope(harness: Harness, workspace: &str, store_id: Option<&str>) -> Result<String> {
    let workspace = Sha256::digest(workspace.as_bytes());
    match (harness, store_id) {
        (Harness::Antigravity, None) => Ok(format!("agy-cli/{workspace:x}")),
        (Harness::Muse, None) => Ok(format!("muse-msp/{workspace:x}")),
        (Harness::Qwen | Harness::MiniMax, None) => {
            Ok(format!("{}-acp/{workspace:x}", harness.name()))
        }
        (Harness::Goose, Some(id))
            if Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == id) =>
        {
            Ok(format!("goose-acp/{id}/{workspace:x}"))
        }
        _ => anyhow::bail!("Invalid ACP topic store"),
    }
}

fn acp_return_matches_on(
    conn: &Connection,
    input: &Instruction,
    author: &Value,
    native: Option<&str>,
    scope: &str,
    body: &Value,
) -> Result<bool> {
    let Some(native) = native else {
        return Ok(false);
    };
    let harness = input
        .target_execution
        .as_ref()
        .context("Return harness missing")?
        .harness;
    anyhow::ensure!(
        matches!(
            harness,
            Harness::Antigravity | Harness::Qwen | Harness::MiniMax
        ),
        "The selected harness has no ACP return contract"
    );
    let call = author["local_request"]
        .as_str()
        .context("Return request missing")?;
    let progress = author["dependency_status"] == "progress";
    if progress
        && !super::session_requests::session_input_allowed_on(conn, &input.id, input.human_id)?
    {
        return Ok(false);
    }
    let body = body.to_string();
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_session_requests c
         JOIN interaction_instructions p ON p.id=c.parent_instruction
         JOIN turns t ON t.id=json_extract(p.doc,'$.local_turn')
         JOIN conversation_entry_generations g ON g.session_id=t.session_id
         WHERE c.id=?1 AND c.human_id=?2
           AND ((?8 AND c.phase='requested') OR
                (NOT ?8 AND c.phase='returned' AND json_extract(c.doc,'$.return_instruction')=?3))
           AND json_extract(c.doc,'$.caller_native')=?4
           AND t.native_thread_id=?4 AND t.execution_native_scope=?5
           AND t.session_id=?6 AND t.execution_harness=?9
           AND t.execution_generation=g.generation
           AND json_extract(t.execution_body,'$.beingRef')=json_extract(?7,'$.beingRef')
           AND json_extract(t.execution_body,'$.embodimentId')=json_extract(?7,'$.embodimentId')
           AND json_extract(t.execution_body,'$.incarnationId')=json_extract(?7,'$.incarnationId'))",
        params![call, input.human_id, input.id, native, scope, input.target_session, body, progress, harness.name()],
        |row| row.get(0),
    )?)
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(crate) struct RoutedOutputAnchor {
    pub directory: std::path::PathBuf,
    pub device: u64,
    pub inode: u64,
}

#[cfg(target_os = "linux")]
pub(crate) struct ResidentRecovery {
    pub instruction: Instruction,
    pub attempt: String,
    pub cursor: u64,
    pub body: Value,
    pub output_anchor: Option<RoutedOutputAnchor>,
}

#[cfg(target_os = "linux")]
pub(crate) enum ResidentControllerClaim {
    Fresh,
    Unconfirmed,
    Settled(Value),
}

#[cfg(target_os = "linux")]
impl Store {
    pub(crate) fn claim_resident_controller(
        &self,
        local: i64,
        attempt: &str,
        call: u64,
        frame: &Value,
    ) -> Result<ResidentControllerClaim> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(frame)?));
        if conn.execute(
            "INSERT OR IGNORE INTO resident_controller_receipts(turn_id,attempt,call_id,request_digest)
             SELECT id,?2,?3,?4 FROM turns WHERE id=?1 AND resident_attempt=?2 AND status='running'
             AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?5)",
            params![local, attempt, call, digest, self.instance_id],
        )? == 1 {
            return Ok(ResidentControllerClaim::Fresh);
        }
        let (expected, reply): (String, Option<String>) = conn
            .query_row(
                "SELECT request_digest,reply FROM resident_controller_receipts
             WHERE turn_id=?1 AND attempt=?2 AND call_id=?3",
                params![local, attempt, call],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .context("Resident controller call has no retained authority")?;
        anyhow::ensure!(expected == digest, "Resident controller request changed");
        match reply {
            Some(raw) => Ok(ResidentControllerClaim::Settled(serde_json::from_str(
                &raw,
            )?)),
            None => Ok(ResidentControllerClaim::Unconfirmed),
        }
    }

    pub(crate) fn settle_resident_controller(
        &self,
        local: i64,
        attempt: &str,
        call: u64,
        response: &Value,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        anyhow::ensure!(
            conn.execute(
                "UPDATE resident_controller_receipts SET reply=?4
             WHERE turn_id=?1 AND attempt=?2 AND call_id=?3 AND reply IS NULL
             AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?5)",
                params![
                    local,
                    attempt,
                    call,
                    serde_json::to_string(response)?,
                    self.instance_id
                ],
            )? == 1,
            "Resident controller reply already settled or writer changed"
        );
        Ok(())
    }

    pub(crate) fn resident_turn_pending(&self, key: SessionKey) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns t JOIN sessions s ON t.session_id=s.id
             WHERE s.chat_id=?1 AND s.thread_id=?2 AND t.status='running' AND t.resident_attempt IS NOT NULL)",
            params![key.chat_id, key.thread_id], |row| row.get(0),
        )?)
    }

    pub(crate) fn resident_recoveries(&self) -> Result<Vec<ResidentRecovery>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut statement = conn.prepare(
            "SELECT i.id,t.from_user_id,t.resident_attempt,t.resident_output_cursor,t.execution_body,
                    t.resident_output_anchor
             FROM turns t JOIN interaction_instructions i ON json_extract(i.doc,'$.local_turn')=t.id
             WHERE t.status='running' AND t.resident_attempt IS NOT NULL AND i.phase='submitting'
               AND t.session_id=i.session_id ORDER BY t.id",
        )?;
        let rows = statement.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, u64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?;
        rows.map(|row| {
            let (id, human, attempt, cursor, body, output_anchor) = row?;
            let instruction = super::interaction::instruction_on(&conn, &id, human)?
                .context("Resident turn's routed instruction is missing")?;
            Ok(ResidentRecovery {
                instruction,
                attempt,
                cursor,
                body: serde_json::from_str(&body)?,
                output_anchor: output_anchor
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?,
            })
        })
        .collect()
    }

    pub(crate) fn adopt_resident_recovery(
        &self,
        selected: &ResidentRecovery,
        steers: &[String],
        goal_clears: &[String],
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let input = &selected.instruction;
        // The broker has already proven its committed input. New submission
        // authorization is not needed to collect that existing attempt. New
        // controller operations and result routing retain their own checks.
        if !receiving_binding_current_on(&tx, input, &self.instance_id)? {
            return Ok(false);
        }
        let adopted = tx.execute(
            "UPDATE interaction_instructions SET instance_id=?1
             WHERE id=?2 AND phase='submitting' AND EXISTS(SELECT 1 FROM turns t
                 JOIN conversation_entry_generations g ON g.session_id=t.session_id
                 WHERE t.id=json_extract(interaction_instructions.doc,'$.local_turn')
                   AND t.status='running' AND t.resident_attempt=?3 AND t.resident_output_cursor=?4
                   AND t.native_thread_id=?5 AND t.execution_generation=g.generation
                   AND NOT EXISTS(SELECT 1 FROM bot_state b WHERE b.key='stopped_turn:'||t.id))",
            params![
                self.instance_id,
                input.id,
                selected.attempt,
                selected.cursor,
                input.native_thread
            ],
        )?;
        if adopted == 1 {
            for (id, goal_control) in steers
                .iter()
                .map(|id| (id, false))
                .chain(goal_clears.iter().map(|id| (id, true)))
            {
                let steer = super::interaction::instruction_on(&tx, id, input.human_id)?
                    .context("Resident correction is not retained")?;
                anyhow::ensure!(
                    (matches!(steer.phase, Phase::Steering | Phase::Accepted)
                        || (goal_control
                            && matches!(steer.phase, Phase::Uncertain | Phase::Rejected)))
                        && steer.local_turn == input.local_turn
                        && steer.target_execution == input.target_execution
                        && steer.native_thread == input.native_thread
                        && steer.admission_epoch == input.admission_epoch,
                    "Resident correction changed its owner, turn or execution binding"
                );
                tx.execute(
                    "UPDATE interaction_instructions SET instance_id=?2 WHERE id=?1",
                    params![id, self.instance_id],
                )?;
            }
        }
        tx.commit()?;
        Ok(adopted == 1)
    }
}

fn claude_goal_resume_on(
    conn: &Connection,
    input: &Instruction,
    local: i64,
    native: &str,
    scope: &str,
) -> Result<Option<ClaudeGoalResume>> {
    let source = super::routing::source_on(conn, &input.id, input.human_id)?;
    let Some(resume_order) = super::dialogue::original_order_on(conn, &source)? else {
        return Ok(None);
    };
    let mut prior = conn.prepare(
        "SELECT i.doc,s.doc,i.phase FROM turns current
         JOIN turns p ON p.session_id=current.session_id
            AND p.execution_generation=current.execution_generation
            AND p.execution_harness='claude' AND p.native_thread_id=?2
            AND p.execution_native_scope=?3 AND p.id<current.id AND p.id>?4
         JOIN interaction_instructions i ON i.session_id=p.session_id
            AND json_extract(i.doc,'$.local_turn')=p.id
         JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?5
         WHERE current.id=?1 AND i.phase IN ('accepted','steering','submitting','uncertain','cancelled')
           AND substr(json_extract(i.doc,'$.text'),1,6)='/goal '
         ORDER BY p.id DESC,i.sequence DESC",
    )?;
    let mut rows = prior.query(params![
        local,
        native,
        scope,
        super::claude_renewal_cutoff_on(conn, local)?,
        input.human_id
    ])?;
    while let Some(row) = rows.next()? {
        let previous: Instruction = serde_json::from_str(&row.get::<_, String>(0)?)?;
        if previous.text.trim_end() == "/goal"
            || !crate::interaction::native_claude_goal(&previous.text)
        {
            continue;
        }
        let retained = previous.claude_goal_control.as_ref();
        let (Some(receipt), Some(condition)) = (
            retained.and_then(|evidence| evidence["receipt"].as_str()),
            retained.and_then(|evidence| evidence["condition"].as_str()),
        ) else {
            // A later goal mutation could already have changed native state.
            return Ok(None);
        };
        let origin: SourceInput = serde_json::from_str(&row.get::<_, String>(1)?)?;
        if row.get::<_, String>(2)? != "accepted"
            || !retained.is_some_and(|evidence| evidence["state"] == "paused")
            || previous.native_thread.as_deref() != Some(native)
            || super::dialogue::original_order_on(conn, &origin)?
                .is_none_or(|pause_order| pause_order >= resume_order)
            || Uuid::parse_str(receipt).is_err()
            || crate::interaction::claude_live_goal_condition(&format!("/goal {condition}"))
                .as_deref()
                != Some(condition)
        {
            return Ok(None);
        }
        return Ok(Some(ClaudeGoalResume {
            pause: previous.id,
            receipt: receipt.to_owned(),
            condition: condition.to_owned(),
            native: native.to_owned(),
            scope: scope.to_owned(),
        }));
    }
    Ok(None)
}

#[derive(Default)]
pub(crate) struct RoutedStartupEvidence<'a> {
    pub handoff_acknowledgement: bool,
    pub claude_goal_resume: Option<&'a ClaudeGoalResume>,
    pub history: Option<&'a Value>,
    pub model_activation: Option<(&'a super::model_activation::ModelLaunch, bool)>,
    pub interruption: Option<&'a Value>,
    pub output_anchor: Option<&'a RoutedOutputAnchor>,
    pub project: Option<(&'a ProjectStartup, SessionKey)>,
    /// The pending migration continuity seed this Claude turn carries.
    pub continuity: Option<&'a super::ContinuitySeed>,
}

impl Store {
    pub(crate) fn routed_acp_return_matches(
        &self,
        input: &Instruction,
        author: &Value,
        native: Option<&str>,
        workspace: &str,
        body: &Value,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let harness = input
            .target_execution
            .as_ref()
            .context("Return harness missing")?
            .harness;
        acp_return_matches_on(
            &conn,
            input,
            author,
            native,
            &acp_scope(harness, workspace, None)?,
            body,
        )
    }

    pub(crate) fn routed_portable_status(
        &self,
        session: i64,
        human: i64,
        engine: &str,
    ) -> Result<(Option<String>, i64)> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT (SELECT t.started_at FROM turns t WHERE t.session_id=s.id AND t.from_user_id=?2
                AND t.execution_harness=?3 AND t.status='running' ORDER BY t.id DESC LIMIT 1),
                (SELECT count(*) FROM interaction_instructions i
                 WHERE i.session_id=s.id AND i.instance_id=?4 AND i.phase='queued'
                 AND json_extract(i.doc,'$.target_execution.harness')=?3
                 AND json_extract(i.doc,'$.local_turn') IS NULL)
             FROM sessions s WHERE s.id=?1 AND s.creator_user_id=?2",
            params![session, human, engine, self.instance_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    // Activity publishes only for an open, routed native turn. Cleanup of an
    // existing card also needs its exact Telegram receipt in the caller.
    pub(crate) fn validate_portable_activity(
        &self,
        key: SessionKey,
        human: i64,
        native: &str,
        retiring: bool,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let owned: bool = conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sessions s
                JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
                JOIN turns t ON t.session_id=s.id AND t.from_user_id=s.creator_user_id
                JOIN conversation_entry_generations g ON g.session_id=s.id
                WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3
                  AND t.native_thread_id=?4 AND t.execution_harness<>'codex'
                  AND (?5 OR (t.status='running' AND t.completed_at IS NULL
                      AND t.execution_generation=g.generation
                      AND NOT EXISTS(SELECT 1 FROM bot_state b WHERE b.key='stopped_turn:'||t.id)))
                  AND (EXISTS(SELECT 1 FROM interaction_instructions i
                      JOIN interaction_sources src ON src.id=i.input_id AND src.human_id=t.from_user_id
                      WHERE i.session_id=s.id AND json_extract(i.doc,'$.local_turn')=t.id
                        AND json_extract(i.doc,'$.target_execution.harness')=t.execution_harness
                        AND json_extract(i.doc,'$.native_input_accepted')=1
                        AND (?5 OR (i.instance_id=?6 AND i.phase='submitting')))
                    -- A human original of the general conversation is a
                    -- conversation input; its native thread is the acceptance.
                    OR EXISTS(SELECT 1 FROM conversation_inputs c
                      WHERE c.local_turn=t.id AND c.session_id=s.id AND c.human_id=t.from_user_id
                        AND json_extract(c.doc,'$.portable.harness')=t.execution_harness
                        AND (?5 OR (c.instance_id=?6 AND c.phase='sending' AND c.retired=0)))))",
            params![key.chat_id, key.thread_id, human, native, retiring, self.instance_id],
            |row| row.get(0),
        )?;
        anyhow::ensure!(owned, "Selected Activity turn or native binding changed");
        Ok(())
    }

    /// A card about a resident Claude console's background work names the
    /// topic's current Claude native session: the latest owned turn that
    /// observed a native thread. Retiring a card accepts any earlier owned one.
    pub(crate) fn validate_portable_background_activity(
        &self,
        key: SessionKey,
        human: i64,
        native: &str,
        retiring: bool,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let owned: bool = conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sessions s
                JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
                JOIN turns t ON t.session_id=s.id AND t.from_user_id=s.creator_user_id
                WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3
                  AND t.execution_harness='claude' AND t.native_thread_id=?4
                  AND (?5 OR t.id=(SELECT MAX(latest.id) FROM turns latest
                      WHERE latest.session_id=s.id AND latest.native_thread_id IS NOT NULL)))",
            params![key.chat_id, key.thread_id, human, native, retiring],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            owned,
            "Selected background card no longer names the topic's native session"
        );
        Ok(())
    }

    pub(crate) fn begin_routed_portable(
        &self,
        input: &Instruction,
        request: &TurnRequest,
    ) -> Result<Option<(i64, bool)>> {
        self.begin_routed_portable_mode(input, request, false)
    }

    pub(crate) fn begin_routed_portable_mode(
        &self,
        input: &Instruction,
        request: &TurnRequest,
        handoff_acknowledgement: bool,
    ) -> Result<Option<(i64, bool)>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = super::interaction::instruction_on(&tx, &input.id, input.human_id)?
            .context("Routed input missing")?;
        anyhow::ensure!(
            current.phase == Phase::Queued
                && current.local_turn.is_none()
                && current.target == request.session_key
                && current.human_id == request.from_user_id
                && if handoff_acknowledgement {
                    handoff_current_on(&tx, &current, &self.instance_id)?
                } else {
                    current_on(&tx, &current, &self.instance_id)?
                },
            "Routed input retired before native preparation"
        );
        let acknowledged = super::session_requests::acknowledgements::exists_on(&tx, &current.id)?;
        if acknowledged
            && (handoff_acknowledgement
                || super::session_requests::acknowledgements::work_pin_on(
                    &tx,
                    &current.id,
                    current.human_id,
                )?
                .is_none())
        {
            return Ok(None);
        }
        if super::portable_rollout::defer_on(&tx, &self.instance_id, &current)? {
            tx.commit()?;
            return Ok(None);
        }
        let paired = paired_host_access_on(&tx, &current)?;
        let local =
            super::record_turn_started_on(&tx, current.target_session, request, Some(&current.id))?;
        let harness = current
            .target_execution
            .as_ref()
            .context("Routed harness is missing")?
            .harness;
        tx.execute(
            "UPDATE turns SET execution_harness=?2 WHERE id=?1",
            params![local, harness.name()],
        )?;
        super::interaction::transport_on(
            &tx,
            &current.id,
            current.human_id,
            local,
            Phase::Queued,
            None,
        )?;
        if !handoff_acknowledgement && harness == Harness::Antigravity {
            bind_agy_batch_on(&tx, &current, local, &self.instance_id)?;
        }
        tx.execute(
            "UPDATE sessions SET busy=1 WHERE id=?1",
            [current.target_session],
        )?;
        if handoff_acknowledgement {
            anyhow::ensure!(
                paired
                    && super::session_requests::acknowledgements::prepare_on(
                        &tx,
                        &current,
                        local,
                        &self.instance_id,
                    )?,
                "Could not reserve one read-only handoff acknowledgement"
            );
        }
        super::portable_rollout::claimed_on(&tx, &current.id)?;
        tx.commit()?;
        Ok(Some((local, paired)))
    }

    pub(crate) fn routed_acp_session(
        &self,
        local: i64,
        harness: Harness,
        body: &Value,
        workspace: &str,
        store_id: Option<&str>,
    ) -> Result<Option<String>> {
        let scope = acp_scope(harness, workspace, store_id)?;
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(
            "SELECT p.native_thread_id FROM turns p
             JOIN turns t ON t.id=?1 AND t.session_id=p.session_id
             WHERE p.id<t.id AND p.execution_harness=?4
               AND p.execution_generation=t.execution_generation
               AND p.execution_native_scope=?2 AND p.native_thread_id IS NOT NULL
               AND json_extract(p.execution_body,'$.beingRef')=json_extract(?3,'$.beingRef')
               AND json_extract(p.execution_body,'$.embodimentId')=json_extract(?3,'$.embodimentId')
               AND json_extract(p.execution_body,'$.incarnationId')=json_extract(?3,'$.incarnationId')
             ORDER BY p.id DESC LIMIT 1",
            params![local, scope, body.to_string(), harness.name()],
            |row| row.get(0),
        ).optional().context("Could not read the selected ACP topic session")
    }

    pub(crate) fn routed_bounded_acp_continuation(
        &self,
        local: i64,
        harness: Harness,
        body: &Value,
        workspace: &str,
    ) -> Result<Option<String>> {
        let scope = acp_scope(harness, workspace, None)?;
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT p.native_thread_id FROM turns p JOIN turns t ON t.id=?1 AND t.session_id=p.session_id
             WHERE p.id<t.id AND p.execution_harness=?3
               AND (p.execution_native_scope IS NULL OR p.execution_native_scope=?4)
               AND p.execution_generation=t.execution_generation AND p.native_thread_id IS NOT NULL
               AND json_extract(p.execution_body,'$.beingRef')=json_extract(?2,'$.beingRef')
               AND json_extract(p.execution_body,'$.embodimentId')=json_extract(?2,'$.embodimentId')
               AND json_extract(p.execution_body,'$.incarnationId')=json_extract(?2,'$.incarnationId')
             ORDER BY p.id DESC LIMIT 1",
            params![local, serde_json::to_string(body)?, harness.name(), scope],
            |row| row.get(0),
        ).optional()?)
    }

    /// Move only the selected Claude execution to a fresh native session.
    /// The logical generation and its pending requests remain owned by this topic.
    pub(crate) fn renew_claude_native(
        &self,
        key: SessionKey,
        human: i64,
        predecessor: Uuid,
        original: Uuid,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        anyhow::ensure!(
            !super::stopping::fenced_on(&tx, key)? && !super::maintenance_writer_held_on(&tx, key)?,
            "Topic is held"
        );
        let changed = tx.execute(
            "INSERT OR IGNORE INTO claude_native_renewals(session_id,generation,predecessor_turn,original)
             SELECT s.id,g.generation,t.id,?5 FROM sessions s
             JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
             JOIN conversation_entry_generations g ON g.session_id=s.id
             JOIN turns t ON t.id=(SELECT max(p.id) FROM turns p WHERE p.session_id=s.id
               AND p.execution_generation=g.generation AND p.execution_harness='claude'
               AND p.native_thread_id IS NOT NULL)
             WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND s.busy=0
               AND t.native_thread_id=?4 AND t.status='completed'
               AND NOT EXISTS(SELECT 1 FROM turns running WHERE running.session_id=s.id AND running.status='running')
               AND NOT EXISTS(SELECT 1 FROM interaction_instructions i WHERE i.session_id=s.id
                 AND i.phase IN ('queued','submitting','steering'))",
            params![key.chat_id,key.thread_id,human,predecessor.to_string(),original.to_string()],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    pub(crate) fn routed_claude_goal_resume(
        &self,
        input: &Instruction,
        local: i64,
        continuation: &ClaudeContinuation,
    ) -> Result<Option<ClaudeGoalResume>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        claude_goal_resume_on(
            &conn,
            input,
            local,
            &continuation.session_id,
            &continuation.scope,
        )
    }

    pub(crate) fn routed_claude_continuations(
        &self,
        local: i64,
        body: &Value,
        goal_control: bool,
    ) -> Result<Vec<ClaudeContinuation>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        // The worker has already been selected for this authenticated body.
        // A manifest-only update preserves local history for the same incarnation.
        // The worker and Gateway still require the exact effective scope before exposure.
        let rejected = claude_rejected_before_work("ranked");
        let mut entries = conn.prepare(&format!(
            "WITH prior AS (
                SELECT p.id,p.session_id,p.status,p.native_thread_id,p.execution_native_scope AS scope
                FROM turns p JOIN turns t ON t.id=?1 AND t.session_id=p.session_id
                WHERE p.id<t.id AND p.id>?4 AND p.execution_harness='claude'
                  AND p.execution_generation=t.execution_generation
                  -- A failed turn whose original never settled past 'accepted'
                  -- (its worker died before an outcome) has no boundary of its
                  -- own: it never shadows the scope's last completed turn.
                  -- Only the turn's root: a correction recovered as accepted
                  -- after its turn failed leaves the root's boundary in force.
                  AND NOT (p.status='failed' AND EXISTS(SELECT 1 FROM interaction_instructions a
                        JOIN bot_state root ON root.key='execution_root:'||p.id
                          AND root.value=json_quote(a.id)
                        WHERE a.session_id=p.session_id AND a.phase='accepted'
                          AND json_extract(a.doc,'$.local_turn')=p.id))
                  AND NOT EXISTS(SELECT 1 FROM bot_state WHERE key='claude_console_unreleased:'||p.id
                        AND value=json_quote(p.resident_attempt))
                  AND (p.execution_native_scope='resume_unavailable'
                       OR (p.native_thread_id IS NOT NULL
                           AND json_extract(p.execution_body,'$.beingRef')=json_extract(?2,'$.beingRef')
                           AND json_extract(p.execution_body,'$.embodimentId')=json_extract(?2,'$.embodimentId')
                           AND json_extract(p.execution_body,'$.incarnationId')=json_extract(?2,'$.incarnationId')))
                  AND NOT EXISTS (SELECT 1 FROM interaction_instructions i
                    WHERE i.session_id=p.session_id AND i.phase='rejected'
                    AND json_extract(i.doc,'$.local_turn')=p.id
                    AND json_type(i.doc,'$.subscription_limit')='object'
                    AND (json_extract(i.doc,'$.native_claude_quota_resume_observed.native') IS NOT p.native_thread_id
                         OR json_extract(i.doc,'$.native_claude_quota_resume_observed.turn') IS NOT p.id))
             ), ranked AS (
                SELECT *,row_number() OVER (PARTITION BY scope ORDER BY id DESC) AS position
                FROM prior WHERE id>coalesce((SELECT max(id) FROM prior WHERE scope='resume_unavailable'),0)
             )
             SELECT native_thread_id,scope,EXISTS(
                 SELECT 1 FROM interaction_instructions q
                 WHERE ranked.status='failed' AND q.phase IN ('rejected','uncertain')
                   AND json_extract(q.doc,'$.local_turn')=ranked.id
                   AND json_extract(q.doc,'$.native_claude_quota_resume_observed.native')=ranked.native_thread_id
                   AND json_extract(q.doc,'$.native_claude_quota_resume_observed.turn')=ranked.id
               ) FROM ranked
             WHERE position=1
               -- A failed boundary (for example a quota cut) is stale once the same
               -- native session completed a later turn, even under another scope.
               AND NOT (status='failed' AND EXISTS(
                   SELECT 1 FROM prior later
                   WHERE later.status='completed'
                     AND later.native_thread_id=ranked.native_thread_id
                     AND later.id>ranked.id))
               AND (?3 OR NOT EXISTS(
                   SELECT 1 FROM prior exposed JOIN interaction_instructions i
                     ON json_extract(i.doc,'$.local_turn')=exposed.id
                   WHERE exposed.native_thread_id=ranked.native_thread_id AND exposed.scope=ranked.scope
                     AND (json_extract(i.doc,'$.native_claude_resume_fenced')=1
                          OR (exposed.status='failed' AND i.phase='uncertain'
                              AND (json_extract(i.doc,'$.native_claude_sdk_abort_observed.native') IS NOT exposed.native_thread_id
                                   OR json_extract(i.doc,'$.native_claude_sdk_abort_observed.turn') IS NOT exposed.id)
                              AND (json_extract(i.doc,'$.native_claude_collector_abort_boundary.native') IS NOT exposed.native_thread_id
                                   OR json_extract(i.doc,'$.native_claude_collector_abort_boundary.turn') IS NOT exposed.id)
                              AND (json_extract(i.doc,'$.native_claude_goal_boundary.native') IS NOT exposed.native_thread_id
                                   OR json_extract(i.doc,'$.native_claude_goal_boundary.turn') IS NOT exposed.id)
                              -- The root's boundary retires its whole turn: a
                              -- correction it took along can stay uncertain.
                              AND NOT EXISTS (
                                  SELECT 1 FROM interaction_instructions root
                                  JOIN json_each(json_array('native_claude_quota_resume_observed',
                                    'native_claude_sdk_abort_observed',
                                    'native_claude_collector_abort_boundary')) boundary
                                  WHERE root.session_id=i.session_id
                                    AND json_extract(root.doc,'$.local_turn')=exposed.id
                                    AND root.phase IN ('rejected','uncertain')
                                    AND json_extract(root.doc,'$.'||boundary.value||'.native')=exposed.native_thread_id
                                    AND json_extract(root.doc,'$.'||boundary.value||'.turn')=exposed.id
                              )
                              -- A later settled writer in the same session and scope
                              -- proves continuity independently of earlier reply outcomes.
                              AND NOT EXISTS (
                                  SELECT 1 FROM prior settled
                                  WHERE settled.native_thread_id=exposed.native_thread_id
                                    AND settled.scope=exposed.scope
                                    AND ((settled.status='completed' AND settled.id>exposed.id)
                                      OR (settled.status='failed' AND settled.id>=exposed.id
                                        AND EXISTS (
                                          SELECT 1 FROM interaction_instructions root
                                          JOIN bot_state binding ON binding.key='execution_root:'||settled.id
                                            AND binding.value=json_quote(root.id)
                                          WHERE root.session_id=i.session_id AND root.phase='cancelled'
                                            AND json_extract(root.doc,'$.native_interrupt_confirmed')=1
                                            AND json_extract(root.doc,'$.native_thread')=settled.native_thread_id
                                            AND (settled.id>exposed.id OR EXISTS (
                                              SELECT 1 FROM json_each(root.doc,
                                                '$.console_interrupt_reconciliation.uncertainCorrections')
                                              WHERE value=i.id
                                            ))
                                        )
                                      )
                                    )
                              )))
               ))
               AND (status='completed' OR (status='failed' AND (?3 OR ({rejected}
                     AND EXISTS(SELECT 1 FROM prior previous
                                WHERE previous.id<ranked.id AND previous.status='completed'
                                  AND previous.native_thread_id=ranked.native_thread_id
                                  AND previous.scope=ranked.scope)
               ) OR EXISTS(
                   SELECT 1 FROM interaction_instructions i
                    WHERE json_extract(i.doc,'$.local_turn')=ranked.id
                      AND ((i.phase='cancelled'
                            AND json_extract(i.doc,'$.native_interrupt_confirmed')=1
                            AND json_extract(i.doc,'$.native_thread')=ranked.native_thread_id)
                        OR (i.phase='uncertain'
                            AND json_extract(i.doc,'$.native_claude_sdk_abort_observed.native')=ranked.native_thread_id
                            AND json_extract(i.doc,'$.native_claude_sdk_abort_observed.turn')=ranked.id)
                        OR (i.phase='uncertain'
                            AND json_extract(i.doc,'$.native_claude_collector_abort_boundary.native')=ranked.native_thread_id
                            AND json_extract(i.doc,'$.native_claude_collector_abort_boundary.turn')=ranked.id)
                        OR (i.phase='retained_unsent'
                            AND json_extract(i.doc,'$.preparation_failure')='claude_resume_session_missing')
                        OR (i.phase IN ('rejected','uncertain')
                            AND json_extract(i.doc,'$.native_claude_quota_resume_observed.native')=ranked.native_thread_id
                            AND json_extract(i.doc,'$.native_claude_quota_resume_observed.turn')=ranked.id))
               ))))
               AND scope IS NOT NULL
             ORDER BY id DESC LIMIT 8",
        ))?;
        let rows = entries.query_map(
            params![
                local,
                serde_json::to_string(body)?,
                goal_control,
                super::claude_renewal_cutoff_on(&conn, local)?
            ],
            |row| {
                Ok(ClaudeContinuation {
                    session_id: row.get(0)?,
                    scope: row.get(1)?,
                    quota_boundary: row.get(2)?,
                })
            },
        )?;
        let mut valid = Vec::new();
        for row in rows {
            let row = row?;
            if valid_claude_scope(&row.scope)
                && Uuid::parse_str(&row.session_id)
                    .is_ok_and(|uuid| uuid.to_string() == row.session_id)
            {
                valid.push(row);
            }
        }
        Ok(valid)
    }

    pub(crate) fn routed_conversation_claude_goal(&self, input: &Instruction) -> Result<bool> {
        if !input
            .target_execution
            .as_ref()
            .is_some_and(|binding| binding.harness == Harness::Claude)
            || !crate::interaction::native_claude_goal(&input.text)
        {
            return Ok(false);
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        let source = super::routing::source_on(&conn, &input.id, input.human_id)?;
        if source.channel != "conversation"
            || super::session_requests::author_on(&conn, &input.input_id)?.is_some()
        {
            return Ok(false);
        }
        let original =
            super::conversation_inputs::read_on(&conn, &source.event_id, input.human_id)?;
        Ok(original.selected_claude_goal()
            && original.text == input.text
            && original.routing.is_some_and(|route| {
                route.target == input.target
                    && route.session == input.target_session
                    && route.selection == "session_destination"
                    && route.instruction.as_deref() == Some(input.id.as_str())
            }))
    }

    pub(crate) fn routed_claude_preserves_quote(
        &self,
        source: &SourceInput,
        target: SessionKey,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        if source.channel != "conversation" {
            let Some(reply) = telegram_reply_on(&conn, source)? else {
                return Ok(false);
            };
            return Ok(
                claude_telegram_quote_on(&conn, source, target, reply.message_id)?
                    != TelegramQuote::Unrelated,
            );
        }
        let original =
            super::conversation_inputs::read_on(&conn, &source.event_id, source.human_id)?;
        Ok(original.paired_actor
            && !original.retired
            && original.reply.as_ref().is_some_and(|reference| {
                reference.portable_quote_candidate()
                    && (original.reply_text_sha256.is_some()
                        || (!reference.context_only && reference.source.starts_with("delivery:")))
            }))
    }

    /// The body of this running turn's own published answer that a Telegram
    /// original quotes, or None. The native session wrote that answer in the
    /// turn the original would steer into, so it needs no quote preparation:
    /// the original joins the running turn like text (2026-12-10).
    pub(crate) fn routed_claude_quote_in_turn(
        &self,
        source: &SourceInput,
        local: i64,
    ) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let Some(reply) = telegram_reply_on(&conn, source)? else {
            return Ok(None);
        };
        Ok(conn
            .query_row(
                "SELECT json_extract(d.doc,'$.body') FROM interaction_delivery_parts p
                 JOIN interaction_public_deliveries d ON d.id=p.delivery_id
                 JOIN interaction_results r ON r.id=d.result_id
                 JOIN turns t ON t.id=r.local_turn
                 WHERE p.message_id=?1 AND d.human_id=?2 AND r.local_turn=?3
                   AND t.status='running' AND t.from_user_id=?2
                   AND json_extract(d.doc,'$.origin.chat_id')=?4
                   AND json_extract(d.doc,'$.origin.thread_id')=?5
                 ORDER BY p.part LIMIT 1",
                params![
                    reply.message_id,
                    source.human_id,
                    local,
                    source.origin.chat_id,
                    source.origin.thread_id
                ],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// Resolve the previous harness and its owned exchanges at a paired Codex turn.
    pub(crate) fn codex_claude_predecessor(
        &self,
        local: i64,
        session: &SessionRecord,
        human: i64,
        update: Option<i64>,
        conversation: Option<&str>,
        routed: Option<&str>,
    ) -> Result<Option<(i64, Option<Value>)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        // Include the predecessor only at the first ordinary Codex boundary
        // after Claude. A later Codex turn already has its native context.
        let predecessor: Option<(i64, String, Option<String>)> = conn.query_row(
            "SELECT prior.id,prior.execution_harness,prior.execution_body
             FROM turns current JOIN turns prior ON prior.session_id=current.session_id
             JOIN sessions owner ON owner.id=current.session_id AND owner.creator_user_id=?3
             JOIN users actor ON actor.tg_user_id=owner.creator_user_id AND actor.allowed=1
             JOIN conversation_entry_generations g ON g.session_id=owner.id
             WHERE current.id=?1 AND current.session_id=?2 AND current.from_user_id=?3
               AND current.status='running' AND current.execution_generation=g.generation
               AND prior.id<current.id AND prior.from_user_id=?3 AND prior.execution_generation=g.generation
               AND prior.status='completed'
               AND prior.native_thread_id IS NOT NULL
             ORDER BY prior.id DESC LIMIT 1",
            params![local, session.id, human],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
        ).optional()?;
        let Some((id, harness, Some(body))) = predecessor else {
            return Ok(None);
        };
        if harness != "claude" {
            return Ok(None);
        }
        let paired = if let Some(routed) = routed {
            let input = super::interaction::instruction_on(&conn, routed, human)?
                .context("Selected Codex continuation original missing")?;
            let local_root: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_state WHERE key=?1 AND json_extract(value,'$')=?2)",
                params![format!("execution_root:{local}"), routed],
                |row| row.get(0),
            )?;
            if !local_root
                || input.target_session != session.id
                || input.target != session.key
                || !input
                    .target_execution
                    .as_ref()
                    .is_some_and(|e| e.harness == Harness::Codex)
                || super::session_requests::author_on(&conn, &input.input_id)?.is_some()
            {
                return Ok(None);
            }
            let source = super::routing::source_on(&conn, routed, human)?;
            match source.channel.as_str() {
                "conversation" => super::conversation_inputs::read_on(
                    &conn,
                    &source.event_id,
                    human,
                )
                .is_ok_and(|original| {
                    original.paired_actor && !original.retired && original.tribu_source.is_none()
                }),
                channel if channel.starts_with("telegram:") => {
                    telegram_original_epoch(&conn, &source, session.key)?.is_some()
                }
                _ => false,
            }
        } else if let Some(input) = conversation {
            super::conversation_inputs::read_on(&conn, input, human).is_ok_and(|original| {
                original.session == session.id
                    && original.entry == session.key
                    && original.local_turn.is_none_or(|turn| turn == local)
                    && original.paired_actor
                    && !original.retired
                    && original.tribu_source.is_none()
            })
        } else if let Some(update) = update {
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM incoming_updates WHERE update_id=?1
                    AND status='started' AND turn_id=?5 AND instance_id=?6
                    AND (json_extract(payload_json,'$.direct_human_text')=1
                         OR json_extract(payload_json,'$.direct_human_attachment')=1)
                    AND json_extract(payload_json,'$.message.from.id')=?2
                    AND json_extract(payload_json,'$.message.chat.id')=?3
                    AND coalesce(json_extract(payload_json,'$.message.message_thread_id'),0)=?4)",
                params![
                    update,
                    human,
                    session.key.chat_id,
                    session.key.thread_id,
                    local,
                    self.instance_id
                ],
                |row| row.get(0),
            )?
        } else {
            false
        };
        if !paired {
            return Ok(None);
        }
        let body: Value = serde_json::from_str(&body)?;
        Ok(Some((
            id,
            owned_history_seed_on(&conn, local, &body, true, None)?,
        )))
    }

    pub(crate) fn routed_topic_history(
        &self,
        caller: SessionKey,
        human: i64,
        request: &crate::execution::ToolInvocation,
        search: &str,
        target: Option<(SessionKey, &crate::interaction::MatrixDestination)>,
    ) -> Result<Value> {
        let search = search.trim();
        anyhow::ensure!(
            (3..=160).contains(&search.len()) && !search.chars().any(char::is_control),
            "Supply one short phrase from the earlier conversation"
        );
        let conn = self.conn.lock().expect("store mutex poisoned");
        let parent = super::interaction::instruction_on(&conn, &request.native_turn, human)?
            .context("Active original is unavailable")?;
        anyhow::ensure!(
            request.harness == Harness::Claude
                && controller_parent_on(
                    &conn,
                    &parent,
                    caller,
                    human,
                    &request.native_session,
                    &request.native_turn,
                    request.local_turn,
                    &self.instance_id,
                )?
                && super::session_requests::author_on(&conn, &parent.input_id)?.is_none()
                && paired_host_access_on(&conn, &parent)?,
            "History lookup requires the current paired-human topic turn"
        );
        let body: String = conn.query_row(
            "SELECT execution_body FROM turns WHERE id=?1",
            [request.local_turn],
            |r| r.get(0),
        )?;
        let body: Value = serde_json::from_str(&body)?;
        let (scope, body) = if let Some((target, selected_body)) = target {
            let crate::interaction::MatrixDestination::Body {
                being_ref,
                embodiment_id,
            } = selected_body
            else {
                anyhow::bail!("Topic history requires a selected local body");
            };
            anyhow::ensure!(
                target.chat_id == caller.chat_id
                    && body.get("beingRef").and_then(Value::as_str) == Some(being_ref.as_str()),
                "Topic history requires the same owned local being"
            );
            let id = super::execution::binding_on(&conn, target, human)?
                .context("Selected topic is unavailable")?
                .execution
                .conversation_id;
            (
                Some((id, human)),
                json!({"beingRef": being_ref, "embodimentId": embodiment_id}),
            )
        } else {
            (None, body)
        };
        let read = |query| {
            owned_history_in_scope_on(&conn, request.local_turn, scope, &body, false, Some(query))?
                .context("Owned history unavailable")
        };
        let found = read(search)?;
        if found["exchanges"].as_array().is_some_and(Vec::is_empty)
            && let mut references = numbered_history_references(search)
            && let Some(reference) = references.next().filter(|value| *value != search)
            && references.all(|other| other.eq_ignore_ascii_case(reference))
        {
            return read(reference);
        }
        Ok(found)
    }

    /// Recover an exact quoted result, or the last completed paired exchange
    /// when the current input did not quote a specific message.
    pub(crate) fn routed_claude_interruption(
        &self,
        local: i64,
        body: &Value,
    ) -> Result<Option<Value>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        claude_interruption_on(&conn, local, body)
    }

    pub(crate) fn routed_claude_history_seed(
        &self,
        input: &Instruction,
        local: i64,
        body: &Value,
    ) -> Result<Option<Value>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let source = super::routing::source_on(&conn, &input.id, input.human_id)?;
        let implicit = if source.channel == "conversation" {
            let original =
                super::conversation_inputs::read_on(&conn, &source.event_id, input.human_id)?;
            if original.retired || !original.paired_actor {
                return Ok(None);
            }
            if let Some(reference) = original
                .reply
                .as_ref()
                .filter(|reference| !reference.source.starts_with("session:"))
            {
                let quote = claude_quoted_seed_for(
                    &conn,
                    &original,
                    reference,
                    input.target,
                    Some(&input.id),
                )?;
                let exact_quote_selected = reference.source.starts_with("delivery:")
                    || (reference.source.starts_with("native:")
                        && original.reply_text_sha256.is_some());
                anyhow::ensure!(
                    !exact_quote_selected || reference.context_only || quote.is_some(),
                    ClaudeContextUnavailable
                );
                return Ok(quote);
            }
            true
        } else if source.channel.starts_with("telegram:") {
            if let Some(reply) = telegram_reply_on(&conn, &source)? {
                match claude_telegram_quote_on(&conn, &source, input.target, reply.message_id)? {
                    TelegramQuote::Selected(seed) => return Ok(Some(seed)),
                    TelegramQuote::Unavailable => return Err(ClaudeContextUnavailable.into()),
                    TelegramQuote::Unrelated
                        if reply.textless_bot_reference
                            && source.origin.thread_id == input.target.thread_id => {}
                    TelegramQuote::Unrelated => return Ok(None),
                }
            }
            true
        } else {
            false
        };
        if !implicit {
            return Ok(None);
        }
        claude_history_for_input_on(&conn, local, body, &input.text)
    }

    pub(crate) fn expose_routed_portable(
        &self,
        input: &Instruction,
        local: i64,
        body: &Value,
        prepared: &Value,
        paired_host_access: bool,
        evidence: RoutedStartupEvidence<'_>,
    ) -> Result<bool> {
        let harness = input
            .target_execution
            .as_ref()
            .context("Routed harness is missing")?
            .harness;
        let native = prepared["native_session_id"]
            .as_str()
            .filter(|id| match harness {
                Harness::Claude | Harness::Antigravity | Harness::Muse => {
                    Uuid::parse_str(id).is_ok_and(|v| v.to_string() == *id)
                }
                Harness::Goose | Harness::Qwen | Harness::MiniMax => {
                    !id.is_empty()
                        && id.len() <= 256
                        && !id.chars().any(|ch| ch.is_control() || ch.is_whitespace())
                }
                Harness::Codex => false,
            })
            .context("Routed native session missing or invalid")?;
        let scope = if harness == Harness::Claude {
            Some(
                prepared["native_session_scope"]
                    .as_str()
                    .filter(|v| valid_claude_scope(v))
                    .context("Routed native session scope missing")?
                    .to_owned(),
            )
        } else if (harness == Harness::Antigravity && prepared["adapter"] == "agy")
            || matches!(harness, Harness::Qwen | Harness::MiniMax)
            || (harness == Harness::Goose && prepared["adapter"] == "goose")
            || (harness == Harness::Muse && prepared["adapter"] == "msp")
        {
            Some(acp_scope(
                harness,
                prepared["workspace"]
                    .as_str()
                    .context("ACP preparation omitted its workspace")?,
                prepared["store_id"].as_str(),
            )?)
        } else {
            None
        };
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = super::interaction::instruction_on(&tx, &input.id, input.human_id)?
            .context("Routed input missing")?;
        if current.phase != Phase::Queued
            || current.local_turn != Some(local)
            || !current_on(&tx, &current, &self.instance_id)?
        {
            return Ok(false);
        }
        // A verified Muse lean start names the exact predecessor it leaves
        // as history; any other change of native session is refused.
        let lean = prepared["lean_resume"]
            .as_object()
            .filter(|_| harness == Harness::Muse);
        // Only a resumable worker continues a topic's native session, and
        // exactly those record a native scope (Claude, an ACP topic adapter,
        // Qwen and MiniMax). A worker that never resumes, such as the deploy
        // canary on a storeless Goose slot, starts a fresh session every turn
        // by design, so its earlier session is not continuity this turn could
        // lose; the Gateway's own prepare-time fence makes the same exception.
        if scope.is_some()
            && let Some(previous) = crate::store::topic_native_predecessor_on(&tx, local)?
            && previous != native
            && lean.and_then(|lean| lean["previous_native_session"].as_str())
                != Some(previous.as_str())
        {
            return Ok(false);
        }
        if let Some(lean) = lean {
            anyhow::ensure!(
                lean["previous_native_session"].as_str() != Some(native),
                "A lean start must open a different native session"
            );
            tx.execute(
                "INSERT INTO audit_log(actor_user_id,action,details_json,created_at)
                 VALUES(?1,'muse_lean_resume',?2,?3)",
                params![
                    current.human_id,
                    json!({"session":{"chat_id":current.target.chat_id,"thread_id":current.target.thread_id},
                        "instruction":current.id,"local_turn":local,"native_session":native,
                        "previous_native_session":lean["previous_native_session"],
                        "context_tokens":lean["context_tokens"],"threshold_tokens":lean["threshold_tokens"],
                        "seed_sha256":lean["seed_sha256"]})
                    .to_string(),
                    now_string()
                ],
            )?;
        }
        if paired_host_access
            && super::routing::source_on(&tx, &current.id, current.human_id)?
                .channel
                .starts_with("local-session")
            && !paired_host_access_on(&tx, &current)?
        {
            return Ok(false);
        }
        if let Some(resume) = evidence.claude_goal_resume
            && (harness != Harness::Claude
                || !paired_host_access
                || !crate::interaction::claude_goal_resume(&current.text)
                || claude_goal_resume_on(
                    &tx,
                    &current,
                    local,
                    native,
                    scope.as_deref().unwrap_or_default(),
                )?
                .as_ref()
                    != Some(resume))
        {
            return Err(ClaudeGoalResumeUnavailable.into());
        }
        if matches!(
            harness,
            Harness::Antigravity | Harness::Qwen | Harness::MiniMax
        ) && let Some(author) = super::session_requests::author_on(&tx, &current.input_id)?
            && author["kind"] == "session_result"
            && !acp_return_matches_on(
                &tx,
                &current,
                &author,
                Some(native),
                scope.as_deref().unwrap_or_default(),
                body,
            )?
        {
            return Ok(false);
        }
        if let Some((project, entry)) = evidence.project
            && !project.current_on(&tx, entry, &current)?
        {
            return Ok(false);
        }
        if let Some(interruption) = evidence.interruption
            && (harness != Harness::Claude
                || !paired_host_access
                || claude_interruption_on(&tx, local, body)?.as_ref() != Some(interruption))
        {
            return Ok(false);
        }
        let history_seed = evidence.history;
        if let Some(quote) = history_seed.filter(|seed| seed["source"].is_string()) {
            let source = super::routing::source_on(&tx, &current.id, current.human_id)?;
            let resolved = if source.channel == "conversation" {
                let original =
                    super::conversation_inputs::read_on(&tx, &source.event_id, current.human_id)?;
                if original.retired || !original.paired_actor {
                    return Ok(false);
                }
                let Some(reference) = original.reply.as_ref() else {
                    return Ok(false);
                };
                claude_quoted_seed_for(
                    &tx,
                    &original,
                    reference,
                    current.target,
                    Some(&current.id),
                )?
            } else if let Some(reply) = telegram_reply_on(&tx, &source)? {
                match claude_telegram_quote_on(&tx, &source, current.target, reply.message_id)? {
                    TelegramQuote::Selected(seed) => Some(seed),
                    _ => None,
                }
            } else {
                None
            };
            if harness != Harness::Claude || !paired_host_access {
                return Ok(false);
            }
            anyhow::ensure!(resolved.as_ref() == Some(quote), ClaudeContextUnavailable);
        }
        if let Some(seed) = history_seed
            .filter(|seed| seed["nativeThread"].is_string() || seed["exchanges"].is_array())
        {
            if harness != Harness::Claude
                || !paired_host_access
                || claude_history_for_input_on(&tx, local, body, &current.text)?.as_ref()
                    != Some(seed)
            {
                return Ok(false);
            }
        }
        let resident_attempt = prepared["residentAttempt"].as_str();
        let resident_cursor = prepared["residentOutputCursor"].as_i64();
        anyhow::ensure!(
            resident_attempt.is_none() && resident_cursor.is_none()
                || (resident_attempt.is_some_and(|id| Uuid::parse_str(id).is_ok())
                    && resident_cursor == Some(1)),
            "Invalid resident worker preparation receipt"
        );
        let output_anchor = resident_attempt
            .and(evidence.output_anchor)
            .map(serde_json::to_string)
            .transpose()?;
        let changed = tx.execute("UPDATE turns SET native_thread_id=?1,execution_native_scope=?2,execution_body=?3,
            resident_attempt=?7,resident_output_cursor=?8,resident_output_anchor=?9
            WHERE id=?4 AND status='running' AND execution_harness=?5 AND native_thread_id IS NULL
            AND execution_generation=(SELECT generation FROM conversation_entry_generations WHERE session_id=turns.session_id)
            AND (?6 IS NULL OR EXISTS(SELECT 1 FROM sessions s WHERE s.id=turns.session_id AND s.cwd=?6))",
            params![native,scope,body.to_string(),local,harness.name(),prepared["workspace"].as_str(),
                resident_attempt,resident_cursor,output_anchor])?;
        if changed != 1 {
            return Ok(false);
        }
        if let Some((expected, charge)) = evidence.model_activation
            && !super::model_activation::reserve_on(
                &tx,
                current.target_session,
                local,
                expected,
                charge,
            )?
        {
            return Ok(false);
        }
        if evidence.handoff_acknowledgement {
            if !super::session_requests::acknowledgements::submit_on(
                &tx,
                &input.id,
                local,
                &self.instance_id,
                native,
            )? {
                return Ok(false);
            }
            tx.commit()?;
            return Ok(true);
        }
        if super::session_requests::acknowledgements::exists_on(&tx, &input.id)? {
            let pin = super::session_requests::acknowledgements::work_pin_on(
                &tx,
                &input.id,
                input.human_id,
            )?;
            if !pin.is_some_and(|(session, pinned_scope)| {
                session == native && scope.as_deref() == Some(pinned_scope.as_str())
            }) {
                return Ok(false);
            }
        }
        // The history an R3 import prepared rides on any work turn of the
        // topic (core M5, C3); any other seed needs paired host access.
        if let Some(seed) = evidence.continuity
            && (harness != Harness::Claude
                || !(paired_host_access || seed.is_engine_history())
                || !super::continuity_seed::record_delivery_on(&tx, seed, local, &input.id)?)
        {
            return Ok(false);
        }
        super::interaction::transport_on(
            &tx,
            &input.id,
            input.human_id,
            local,
            Phase::Submitting,
            None,
        )?;
        // The messages that joined this turn's prompt are submitted with it,
        // or the prompt is not submitted at all.
        for joined in agy_batch_on(&tx, &current, local)? {
            if joined.phase != Phase::Queued || !current_on(&tx, &joined, &self.instance_id)? {
                return Ok(false);
            }
            super::interaction::transport_on(
                &tx,
                &joined.id,
                input.human_id,
                local,
                Phase::Submitting,
                None,
            )?;
        }

        if let Some(resume) = evidence.claude_goal_resume {
            tx.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.claude_goal_resume',json(?2))
                 WHERE id=?1",
                params![input.id, serde_json::to_string(resume)?],
            )?;
        }

        if harness == Harness::Muse {
            let command_id = prepared["native_command_id"]
                .as_str()
                .filter(|id| {
                    Uuid::parse_str(id)
                        .is_ok_and(|uuid| uuid.get_version_num() == 7 && uuid.to_string() == *id)
                })
                .context("Missing Muse native command ID")?;
            tx.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_muse_command_id',?2) WHERE id=?1",
                params![input.id, command_id],
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn set_owned_session_cwd(
        &self,
        key: SessionKey,
        human: i64,
        cwd: &std::path::Path,
    ) -> Result<()> {
        let path = cwd.to_str().context("Workspace path is not UTF-8")?;
        anyhow::ensure!(
            cwd.is_absolute() && path.len() <= 4096,
            "Invalid workspace directory"
        );
        let conn = self.conn.lock().expect("store mutex poisoned");
        ensure_cwd_unshared_on(&conn, key, cwd)?;
        anyhow::ensure!(conn.execute(
            "UPDATE sessions SET cwd=?1,updated_at=?2 WHERE chat_id=?3 AND thread_id=?4
             AND creator_user_id=?5 AND EXISTS(SELECT 1 FROM users WHERE tg_user_id=?5 AND allowed=1)",
            params![path, now_string(), key.chat_id, key.thread_id, human],
        )? == 1, "Selected topic workspace owner changed");
        Ok(())
    }

    /// The originals that joined the Antigravity turn `local` of `root`
    /// and still wait for its submission, in capture order.
    /// Whether the queued instruction `id` is held behind its Antigravity
    /// topic's quota refusal (`agy_quota_held`).
    pub(crate) fn interaction_quota_held(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM interaction_instructions i WHERE i.id=?1 AND {})",
                agy_quota_held("i")
            ),
            [id],
            |row| row.get(0),
        )?)
    }

    /// The paired human's queued, unbound originals of an Antigravity topic,
    /// in capture order: what the topic's next turn starts from.
    pub(crate) fn agy_queued_originals(&self, session: i64, human: i64) -> Result<Vec<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query = conn.prepare(
            "SELECT i.id FROM interaction_instructions i
             JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2
             WHERE i.session_id=?1 AND i.phase='queued'
               AND json_extract(i.doc,'$.local_turn') IS NULL
               AND json_extract(i.doc,'$.target_execution.harness')='antigravity'
               AND (s.channel='conversation' OR s.channel LIKE 'telegram:%')
               AND NOT EXISTS(SELECT 1 FROM interaction_session_authors a WHERE a.input_id=s.id)
             ORDER BY i.sequence",
        )?;
        Ok(query
            .query_map(params![session, human], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn routed_portable_batch(
        &self,
        root: &Instruction,
        local: i64,
    ) -> Result<Vec<Instruction>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(agy_batch_on(&conn, root, local)?
            .into_iter()
            .filter(|joined| joined.phase == Phase::Queued)
            .collect())
    }

    pub(crate) fn routed_telegram_forward(&self, source: &SourceInput) -> Result<Option<Value>> {
        telegram_forward_on(&self.conn.lock().expect("store mutex poisoned"), source)
    }

    pub(crate) fn routed_live_claude_goal_request(&self, input: &Instruction) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        authored_claude_goal_clear_on(&conn, input)
    }

    pub(crate) fn routed_worker_steer_allowed(
        &self,
        root: &Instruction,
        local: i64,
        id: &str,
        workspace: &std::path::Path,
        goal_control: bool,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let Some(active) = super::interaction::instruction_on(&conn, &root.id, root.human_id)?
        else {
            return Ok(false);
        };
        let Some(next) = super::interaction::instruction_on(&conn, id, root.human_id)? else {
            return Ok(false);
        };
        let same_workspace: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1 AND cwd=?2)",
            params![
                active.target_session,
                workspace.to_str().context("Workspace path is not UTF-8")?
            ],
            |row| row.get(0),
        )?;
        Ok(same_workspace
            && active.phase == Phase::Submitting
            && active.local_turn == Some(local)
            && next.phase == Phase::Steering
            && next.local_turn == Some(local)
            && next.target_execution == active.target_execution
            && active.native_thread.is_some()
            && active.native_thread == next.native_thread
            && next
                .recovered_claude_session
                .as_ref()
                .is_none_or(|pinned| active.native_thread.as_ref() == Some(pinned))
            && (if goal_control {
                crate::interaction::ClaudeGoalClear::from_command(&next.text).is_some()
                    && live_claude_goal_clear_allowed_on(&conn, &next)?
            } else {
                match super::session_requests::author_on(&conn, &next.input_id)? {
                    None => paired_host_access_on(&conn, &next)?,
                    Some(author)
                        if active
                            .target_execution
                            .as_ref()
                            .is_some_and(|binding| binding.harness == Harness::Claude)
                            && matches!(
                                author["kind"].as_str(),
                                Some("session_request" | "session_result")
                            )
                            && author["claude_goal"] != true =>
                    {
                        paired_host_access_on(&conn, &next)?
                    }
                    // The paired human's own late-originals packet joins a
                    // running Claude turn at its next native boundary.
                    Some(author)
                        if active
                            .target_execution
                            .as_ref()
                            .is_some_and(|binding| binding.harness == Harness::Claude)
                            && author["kind"] == super::late_originals::LATE_AUTHOR
                            && author["authorized_human"].as_i64() == Some(next.human_id) =>
                    {
                        true
                    }
                    Some(_) => false,
                }
            })
            && current_on(&conn, &active, &self.instance_id)?
            && current_on(&conn, &next, &self.instance_id)?)
    }

    /// Retain incorporation observed on a native reply frame before the final
    /// result, so ordinary coordination can use the correct human original.
    pub(crate) fn acknowledge_claude_steer(
        &self,
        root: &Instruction,
        local: i64,
        ids: &[&str],
        projection_entry: Option<SessionKey>,
        recovering: bool,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let active = super::interaction::instruction_on(&tx, &root.id, root.human_id)?
            .context("Steer has no retained root")?;
        let writer: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?1)",
            [&self.instance_id],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            writer
                && active.phase == Phase::Submitting
                && active.local_turn == Some(local)
                && active.native_thread.is_some(),
            "Claude steering writer changed"
        );
        // The root's own anchor: its reply covers every correction it took.
        let harness = active
            .target_execution
            .as_ref()
            .map_or(Harness::Claude, |binding| binding.harness);
        anyhow::ensure!(
            matches!(harness, Harness::Claude | Harness::Muse),
            "Native steering receipt from an unsupported harness"
        );
        let anchor = format!("gateway:{}:{}", harness.name(), root.id);
        for id in ids {
            let next = super::interaction::instruction_on(&tx, id, root.human_id)?
                .context("Claude steer input missing")?;
            anyhow::ensure!(
                (next.phase == Phase::Steering
                    || (recovering
                        && next.phase == Phase::Accepted
                        && next.native_turn.as_deref() == Some(anchor.as_str())))
                    && next.local_turn == Some(local)
                    && next.native_thread == active.native_thread
                    && next.target_execution == active.target_execution,
                "Claude incorporation does not match the retained input"
            );
            if next.phase == Phase::Accepted {
                continue; // The previous collector committed this exact receipt.
            }
            let incorporated = super::interaction::transport_on(
                &tx,
                id,
                root.human_id,
                local,
                Phase::Accepted,
                Some(&anchor),
            )?;
            if let Some(entry) = projection_entry {
                super::topic_publications::accepted_portable_original_on(
                    &tx,
                    &incorporated,
                    local,
                    entry,
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// A finished reply while a native goal is continuing is a result of
    /// one incorporated human correction. The physical turn stays open.
    pub(crate) fn record_live_claude_correction(
        &self,
        root: &Instruction,
        local: i64,
        correction_id: Uuid,
        reply_id: Uuid,
        text: &str,
    ) -> Result<Vec<Delivery>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let active = super::interaction::instruction_on(&tx, &root.id, root.human_id)?
            .context("Live Claude reply has no retained root")?;
        let correction_id = correction_id.to_string();
        let next = super::interaction::instruction_on(&tx, &correction_id, root.human_id)?
            .context("Live Claude reply has no retained correction")?;
        let anchor = format!("gateway:claude:{}", root.id);
        let native = active
            .native_thread
            .as_deref()
            .context("No Claude native session")?;
        if active.phase != Phase::Submitting
            || active.local_turn != Some(local)
            || !current_on(&tx, &active, &self.instance_id)?
            || super::stopping::fenced_on(&tx, active.target)?
            || next.id == active.id
            || next.phase != Phase::Accepted
            || next.local_turn != Some(local)
            || next.native_thread.as_deref() != Some(native)
            || next.native_turn.as_deref() != Some(anchor.as_str())
            || next.target_execution != active.target_execution
            || !paired_host_access_on(&tx, &next)?
            || !current_on(&tx, &next, &self.instance_id)?
            || super::session_requests::author_on(&tx, &next.input_id)?.is_some_and(|author| {
                author["kind"] != "session_request" || author["claude_goal"] == true
            })
        {
            return Ok(Vec::new());
        }
        let prefix = format!("claude-correction:{correction_id}:");
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_results WHERE local_turn=?1
                AND native_thread=?2 AND native_turn=?3 AND item_id LIKE (?4||'%'))",
            params![local, native, anchor, prefix],
            |row| row.get::<_, bool>(0),
        )? {
            return Ok(Vec::new());
        }
        let result = super::routing::result_on(
            &tx,
            &self.instance_id,
            &correction_id,
            root.human_id,
            local,
            native,
            &anchor,
            &format!("{prefix}{reply_id}"),
            text,
            true,
            true,
        )?;
        tx.commit()?;
        Ok(result)
    }

    /// The marked reply of one human correction as the console's transcript
    /// holds it, offered by the console forwarder: the turn's worker may have
    /// died before its `steer_reply`. While the turn runs its worker owns the
    /// reply. Afterwards it is recorded as `record_live_claude_correction`
    /// would have done, under the same result identity, unless that already
    /// happened or the reply was this turn's answer.
    pub(crate) fn recover_unsent_claude_correction(
        &self,
        key: SessionKey,
        human: i64,
        correction: Uuid,
        native: Uuid,
        reply: Uuid,
        text: &str,
    ) -> Result<(super::topic_publications::ConsoleReceipt, Vec<Delivery>)> {
        use super::topic_publications::ConsoleReceipt as Receipt;
        let missing = || Ok((Receipt::Missing, Vec::new()));
        let body = crate::interaction::visible_answer(text).trim();
        if body.is_empty() {
            return Ok((Receipt::Empty, Vec::new()));
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = correction.to_string();
        let native = native.to_string();
        let Some(next) = super::interaction::instruction_on(&tx, &id, human)? else {
            return missing();
        };
        let Some(local) = next.local_turn else {
            return missing();
        };
        if next.target != key || next.native_thread.as_deref() != Some(native.as_str()) {
            return missing();
        }
        let prefix = format!("claude-correction:{id}:");
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM interaction_results WHERE local_turn=?1 AND native_thread=?2
                AND (item_id LIKE (?3||'%') OR native_turn='gateway:claude:'||?4
                    OR item_id='final' AND trim(body)=?5))",
            params![local, native, prefix, id, body],
            |row| row.get::<_, bool>(0),
        )? {
            return Ok((Receipt::Same, Vec::new()));
        }
        let (running, root, fenced): (bool, Option<String>, bool) = tx.query_row(
            "SELECT t.status='running', json_extract(b.value,'$'),
                coalesce(json_extract(i.doc,'$.native_claude_resume_fenced'),0)
             FROM turns t LEFT JOIN bot_state b ON b.key='execution_root:'||t.id
             LEFT JOIN interaction_instructions i ON i.id=json_extract(b.value,'$')
             WHERE t.id=?1",
            [local],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if running {
            return Ok((Receipt::Running, Vec::new()));
        }
        let Some(root) = root.filter(|root| *root != id) else {
            return missing();
        };
        let anchor = format!("gateway:claude:{root}");
        let accepted = match next.phase {
            Phase::Accepted => next.native_turn.as_deref() == Some(anchor.as_str()),
            // The worker died before it could confirm the correction: the
            // console's reply to it is the native evidence. A fenced turn
            // keeps the owner's own recovery.
            Phase::Uncertain => !fenced,
            _ => false,
        };
        if !accepted
            || super::stopping::fenced_on(&tx, key)?
            || !paired_host_access_on(&tx, &next)?
            || !current_on(&tx, &next, &self.instance_id)?
            || super::session_requests::author_on(&tx, &next.input_id)?.is_some()
        {
            return missing();
        }
        super::interaction::transport_on(&tx, &id, human, local, Phase::Accepted, Some(&anchor))?;
        let deliveries = super::routing::result_on(
            &tx,
            &self.instance_id,
            &id,
            human,
            local,
            &native,
            &anchor,
            &format!("{prefix}{reply}"),
            text,
            true,
            true,
        )?;
        tx.commit()?;
        Ok((Receipt::New, deliveries))
    }

    pub(crate) fn settle_live_claude_goal_clear(
        &self,
        root: &Instruction,
        local: i64,
        operation: Uuid,
        receipt: Uuid,
        condition: &str,
        projection_entry: Option<SessionKey>,
    ) -> Result<Vec<Delivery>> {
        use crate::interaction::ClaudeGoalClear;

        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let active = super::interaction::instruction_on(&tx, &root.id, root.human_id)?
            .context("Live Claude goal control has no retained root")?;
        let operation = operation.to_string();
        let next = super::interaction::instruction_on(&tx, &operation, root.human_id)?
            .context("Live Claude goal control has no retained original")?;
        let action = ClaudeGoalClear::from_command(&next.text)
            .context("Retained original is not a Claude goal clear or pause")?;
        let native = active
            .native_thread
            .as_deref()
            .context("No Claude native session")?;
        let anchor = format!("gateway:claude:{}", active.id);
        let receipt = receipt.to_string();
        if next.phase == Phase::Accepted
            && next.local_turn == Some(local)
            && next.native_thread.as_deref() == Some(native)
            && tx.query_row(
                "SELECT coalesce(json_extract(doc,'$.claude_goal_control.receipt')=?2,0)
                 FROM interaction_instructions WHERE id=?1",
                params![operation, receipt],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(Vec::new());
        }
        anyhow::ensure!(
            active.phase == Phase::Submitting
                && active.local_turn == Some(local)
                && active
                    .target_execution
                    .as_ref()
                    .is_some_and(|b| b.harness == Harness::Claude)
                && matches!(next.phase, Phase::Steering | Phase::Uncertain)
                && next.local_turn == Some(local)
                && next.native_thread.as_deref() == Some(native)
                && next.target_execution == active.target_execution
                && active.active_claude_goal_condition().as_deref() == Some(condition)
                && live_claude_goal_clear_allowed_on(&tx, &next)?
                && current_on(&tx, &active, &self.instance_id)?
                && current_on(&tx, &next, &self.instance_id)?,
            "Live Claude goal receipt does not match its admitted execution"
        );
        let paused = action == ClaudeGoalClear::Pause;
        let doc = json!({
            "receipt": receipt,
            "state": if paused { "paused" } else { "cleared" },
            "condition": if paused { Some(condition) } else { None },
        });
        tx.execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.claude_goal_control',json(?2),
                '$.native_input_accepted',json('true'))
             WHERE id=?1",
            params![operation, doc.to_string()],
        )?;
        let admitted = super::interaction::transport_on(
            &tx,
            &operation,
            root.human_id,
            local,
            Phase::Accepted,
            Some(&anchor),
        )?;
        if let Some(entry) = projection_entry {
            super::topic_publications::accepted_portable_original_on(&tx, &admitted, local, entry)?;
        }
        let result = super::routing::result_on(
            &tx,
            &self.instance_id,
            &operation,
            root.human_id,
            local,
            native,
            &anchor,
            &format!("claude-correction:{operation}:{receipt}"),
            if paused {
                "Goal paused."
            } else {
                "Goal cleared."
            },
            true,
            true,
        )?;
        tx.commit()?;
        Ok(result)
    }

    /// Record incorporation separately from result settlement. Preparation and
    /// transport commitment alone supply no native acceptance evidence.
    pub(crate) fn record_routed_input_acceptance(
        &self,
        input: &Instruction,
        local: i64,
        native: &str,
        projection_entry: Option<SessionKey>,
        resident_position: Option<(&str, u64)>,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current = super::interaction::instruction_on(&tx, &input.id, input.human_id)?
            .context("Routed input missing")?;
        if current.phase != Phase::Submitting
            || current.local_turn != Some(local)
            || current.native_thread.as_deref() != Some(native)
            || !current_on(&tx, &current, &self.instance_id)?
        {
            return Ok(false);
        }
        let changed = tx.execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_input_accepted',json('true'))
             WHERE id=?1 AND instance_id=?2 AND phase='submitting'
             AND coalesce(json_extract(doc,'$.native_input_accepted'),0)=0
             AND EXISTS(SELECT 1 FROM turns WHERE id=?3 AND status='running' AND native_thread_id=?4)",
            params![input.id, self.instance_id, local, native],
        )?;
        if let Some((attempt, cursor)) = resident_position {
            // Commit the protocol cursor with the canonical receipt and
            // projection. A successor cannot skip an uncommitted acceptance.
            anyhow::ensure!(
                tx.execute(
                    "UPDATE turns SET resident_output_cursor=?3
                 WHERE id=?1 AND resident_attempt=?2 AND resident_output_cursor<=?3",
                    params![local, attempt, cursor],
                )? == 1,
                "Resident input acceptance does not match the committed attempt"
            );
        }
        if changed == 1 {
            super::topic_publications::accepted_handoff_projection_on(&tx, input, local)?;
            super::topic_publications::handoff_running_on(&tx, input, local)?;
            if let Some(entry) = projection_entry {
                super::topic_publications::accepted_portable_original_on(&tx, input, local, entry)?;
            }
            for joined in agy_batch_on(&tx, &current, local)? {
                tx.execute(
                    "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_input_accepted',json('true'))
                     WHERE id=?1 AND phase='submitting'
                     AND coalesce(json_extract(doc,'$.native_input_accepted'),0)=0",
                    [&joined.id],
                )?;
                if let Some(entry) = projection_entry {
                    super::topic_publications::accepted_portable_original_on(
                        &tx, &joined, local, entry,
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Builds the record an earlier release left for a preliminary
    /// acknowledgement. Gateway no longer starts one.
    #[cfg(test)]
    pub(crate) fn finish_routed_handoff_acknowledgement(
        &self,
        input: &Instruction,
        local: i64,
        outcome: &Value,
        wait_for_telegram: bool,
    ) -> Result<()> {
        use super::session_requests::acknowledgements;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = super::interaction::instruction_on(&tx, &input.id, input.human_id)?
            .context("Handoff instruction disappeared")?;
        anyhow::ensure!(
            current.phase == Phase::Queued && current.local_turn == Some(local),
            "Handoff acknowledgement no longer owns its preparation"
        );
        let answered = if outcome["phase"] == "completed"
            && handoff_current_on(&tx, &current, &self.instance_id)?
        {
            // Publish only the prose; a work declaration belongs to the work turn.
            let message = crate::interaction::visible_answer(
                outcome["text"]
                    .as_str()
                    .context("Missing acknowledgement text")?,
            )
            .trim();
            let native = outcome["sessionId"]
                .as_str()
                .context("Missing acknowledgement session")?;
            acknowledgements::answer_on(
                &tx,
                &input.id,
                local,
                &self.instance_id,
                native,
                message,
                None,
            )?
        } else {
            false
        };
        if outcome["phase"] == "not_submitted" {
            super::model_activation::refund_on(&tx, local)?;
        }
        if !answered {
            anyhow::ensure!(
                acknowledgements::finish_attempt_on(&tx, &input.id, local, &self.instance_id)?,
                "Handoff acknowledgement attempt no longer owns its outcome"
            );
        }
        // This is the acknowledgement's local turn. The work original was
        // never submitted and stays held for a publication-backed release.
        super::interaction::transport_on(
            &tx,
            &input.id,
            input.human_id,
            local,
            Phase::RetainedUnsent,
            None,
        )?;
        tx.execute(
            "UPDATE turns SET status=?2,assistant_text=?3,completed_at=?4 WHERE id=?1 AND status='running'",
            params![local, if answered { "completed" } else { "failed" },
                outcome["text"].as_str().filter(|_| answered), now_string()],
        )?;
        if answered {
            super::retain_claude_session_usage_on(&tx, local, outcome)?;
            super::retain_native_model_on(&tx, local, outcome)?;
            super::topic_publications::handoff_acknowledgement_on(
                &tx,
                input,
                local,
                wait_for_telegram,
            )?;
        }
        tx.execute(
            "UPDATE sessions SET busy=0 WHERE id=?1 AND NOT EXISTS(
                SELECT 1 FROM turns WHERE session_id=?1 AND status='running')",
            [input.target_session],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn finish_routed_portable(
        &self,
        input: &Instruction,
        local: i64,
        outcome: &Value,
        projection_entry: Option<SessionKey>,
        artifact_job: Option<&Value>,
    ) -> Result<Vec<Delivery>> {
        self.finish_routed_portable_inner(
            input,
            local,
            outcome,
            projection_entry,
            artifact_job,
            None,
            false,
        )
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn finish_closed_resident_console(
        &self,
        input: &Instruction,
        local: i64,
        outcome: &Value,
        projection_entry: SessionKey,
    ) -> Result<Vec<Delivery>> {
        self.finish_routed_portable_inner(
            input,
            local,
            outcome,
            Some(projection_entry),
            None,
            None,
            true,
        )
    }

    /// Root instruction, resident attempt, native session, scope and whether
    /// the root's native acceptance was observed.
    #[cfg(target_os = "linux")]
    pub(crate) fn pending_claude_resume_boundary(
        &self,
        session: i64,
        human: i64,
    ) -> Result<Option<ClaudeResumeBoundary>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let candidate: Option<(String, String, String, String, bool)> = conn
            .query_row(
                "SELECT i.id,t.resident_attempt,t.native_thread_id,t.execution_native_scope,
                        coalesce(json_extract(i.doc,'$.native_input_accepted'),0)
                 FROM sessions s JOIN conversation_entry_generations g ON g.session_id=s.id
                 JOIN turns latest ON latest.id=(SELECT max(x.id) FROM turns x
                     WHERE x.session_id=s.id AND x.native_thread_id IS NOT NULL)
                 JOIN turns t ON t.session_id=s.id AND t.execution_generation=g.generation
                 JOIN bot_state b ON b.key='execution_root:'||t.id
                 JOIN interaction_instructions i ON i.session_id=s.id AND b.value=json_quote(i.id)
                 WHERE s.id=?1 AND s.creator_user_id=?2 AND s.busy=0 AND t.from_user_id=?2
                   AND t.execution_harness='claude' AND t.status='failed'
                   AND t.resident_attempt IS NOT NULL AND t.execution_native_scope IS NOT NULL
                   AND t.native_thread_id=latest.native_thread_id
                   AND t.execution_native_scope=latest.execution_native_scope
                   AND t.execution_generation=latest.execution_generation
                   AND i.phase='uncertain' AND json_extract(i.doc,'$.local_turn')=t.id
                   AND json_extract(i.doc,'$.native_thread')=t.native_thread_id
                   AND json_type(i.doc,'$.native_claude_resume_fenced') IS NULL
                   AND json_type(i.doc,'$.native_claude_collector_abort_boundary') IS NULL
                   AND json_type(i.doc,'$.native_claude_goal_boundary') IS NULL
                   AND json_type(i.doc,'$.native_claude_sdk_abort_observed') IS NULL
                   AND (latest.id=t.id OR (latest.status='completed' AND latest.prompt='/goal'
                       AND json_extract(i.doc,'$.native_input_accepted')=1))
                 ORDER BY t.id DESC LIMIT 1",
                params![session, human],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        candidate
            .map(|(root, attempt, native, scope, accepted)| {
                Ok((root, Uuid::parse_str(&attempt)?, native, scope, accepted))
            })
            .transpose()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn claude_console_recovery_binding(
        &self,
        input: &Instruction,
        local: i64,
    ) -> Result<(Uuid, Value)> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (attempt, body): (String, String) = conn.query_row(
            "SELECT resident_attempt,execution_body FROM turns
             WHERE id=?1 AND from_user_id=?2 AND session_id=?3 AND execution_harness='claude'",
            params![local, input.human_id, input.target_session],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok((Uuid::parse_str(&attempt)?, serde_json::from_str(&body)?))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn recover_claude_console_terminal(
        &self,
        input: &Instruction,
        local: i64,
        attempt: Uuid,
        receipt: &ConsoleTerminalReceipt,
        projection_entry: SessionKey,
    ) -> Result<Vec<Delivery>> {
        self.finish_routed_portable_inner(
            input,
            local,
            &json!({"phase":"completed","sessionId":receipt.session_id,"text":receipt.text}),
            Some(projection_entry),
            None,
            Some((attempt, receipt)),
            false,
        )
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn reconcile_native_handoff_acceptance(
        &self,
        input: &Instruction,
        local: i64,
        attempt: Uuid,
        receipt: &ConsoleUnansweredReceipt,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = super::interaction::instruction_on(&tx, &input.id, input.human_id)?
            .context("Retained handoff missing")?;
        let native = receipt.session_id.to_string();
        anyhow::ensure!(
            current.id == receipt.input_id.to_string()
                && current.phase == Phase::Uncertain
                && current.local_turn == Some(local)
                && current.native_thread.as_deref() == Some(native.as_str())
                && !super::stopping::fenced_on(&tx, current.target)?
                && !super::maintenance_writer_held_on(&tx, current.target)?,
            "Handoff receipt does not match the retained attempt"
        );
        let changed = tx.execute(
            "UPDATE interaction_instructions
             SET doc=json_set(doc,'$.native_input_accepted',json('true'))
             WHERE id=?1 AND phase='uncertain'
               AND EXISTS(SELECT 1 FROM interaction_session_requests
                   WHERE target_instruction=?1 AND human_id=?2 AND phase='requested')
               AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?6)
               AND EXISTS(SELECT 1 FROM turns t
                 JOIN sessions s ON s.id=t.session_id AND s.creator_user_id=t.from_user_id
                 JOIN users u ON u.tg_user_id=t.from_user_id AND u.allowed=1
                 JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
                 JOIN bot_state root ON root.key='execution_root:'||t.id AND root.value=json_quote(?1)
                 WHERE t.id=?3 AND t.from_user_id=?2 AND t.resident_attempt=?4 AND t.native_thread_id=?5
                   AND t.execution_harness='claude' AND t.status='failed' AND s.busy=0
                   AND s.force_fresh_thread=0
                   AND NOT EXISTS(SELECT 1 FROM turns newer WHERE newer.session_id=s.id
                     AND (newer.status='running' OR (newer.id>t.id AND newer.native_thread_id IS NOT NULL))))",
            params![current.id,current.human_id,local,attempt.to_string(),native,self.instance_id],
        )?;
        anyhow::ensure!(
            changed == 1,
            "Retired handoff no longer belongs to this topic"
        );
        let accepted = super::interaction::transport_on(
            &tx,
            &current.id,
            current.human_id,
            local,
            Phase::Accepted,
            Some(&format!("gateway:claude:{}", current.id)),
        )?;
        tx.execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_handoff_receipt',?2)
             WHERE id=?1",
            params![current.id, receipt.root_id.to_string()],
        )?;
        super::topic_publications::accepted_handoff_projection_on(&tx, &accepted, local)?;
        super::topic_publications::handoff_outcome_on(&tx, &accepted, "delivered_no_reply")?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn reconcile_unreleased_claude_console(
        &self,
        input: &Instruction,
        local: i64,
        attempt: Uuid,
        draft_only: bool,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        anyhow::ensure!(
            !super::stopping::fenced_on(&tx, input.target)?
                && !super::maintenance_writer_held_on(&tx, input.target)?,
            "Topic is held"
        );
        let source = super::routing::source_on(&tx, &input.id, input.human_id)?;
        let update = source
            .update_id
            .context("Expected a direct Telegram original")?;
        anyhow::ensure!(
            source.origin.chat_id == input.target.chat_id
                && source.origin.thread_id == input.target.thread_id
                && source.channel.starts_with("telegram:"),
            "Expected the owning Telegram original"
        );
        let changed = tx.execute(
            "UPDATE interaction_instructions AS i SET phase='retained_unsent',
               doc=json_set(doc,'$.phase','retained_unsent','$.console_unreleased_attempt',?4)
             WHERE i.id=?1 AND i.phase='uncertain'
               AND json_extract(doc,'$.local_turn')=?2
               AND coalesce(json_extract(doc,'$.native_input_accepted'),0)=0
               AND json_extract(doc,'$.native_turn') IS NULL
               AND NOT EXISTS(SELECT 1 FROM native_input_receipts WHERE update_id=?5)
               AND EXISTS(SELECT 1 FROM bot_state WHERE key='execution_root:'||?2 AND value=json_quote(?1))
               AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?6)
               AND EXISTS(SELECT 1 FROM turns t JOIN sessions s ON s.id=t.session_id
                 JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
                 JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
                 WHERE t.id=?2 AND t.session_id=i.session_id AND s.creator_user_id=?3 AND s.busy=0
                   AND t.resident_attempt=?4 AND t.status='failed' AND t.execution_harness='claude'
                   AND t.native_thread_id=json_extract(i.doc,'$.native_thread')
                   AND NOT EXISTS(SELECT 1 FROM turns newer WHERE newer.session_id=s.id
                     AND (newer.status='running' OR (newer.id>t.id AND newer.native_thread_id IS NOT NULL
                        AND (NOT ?7 OR newer.native_thread_id<>t.native_thread_id
                             OR newer.execution_generation IS NOT t.execution_generation)))))",
            params![input.id,local,input.human_id,attempt.to_string(),update,self.instance_id,draft_only],
        )?;
        anyhow::ensure!(
            changed == 1,
            "Unreleased Claude attempt or selected topic changed"
        );
        tx.execute(
            "INSERT INTO bot_state(key,value) VALUES(?1,json_quote(?2))",
            params![
                format!("claude_console_unreleased:{local}"),
                attempt.to_string()
            ],
        )?;

        tx.commit()?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn claude_sdk_abort_scope(
        &self,
        input: &Instruction,
        local: i64,
        native: &str,
    ) -> Result<String> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT execution_native_scope FROM turns WHERE id=?1 AND session_id=?2
               AND native_thread_id=?3 AND execution_harness='claude' AND status='failed'",
            params![local, input.target_session, native],
            |r| r.get(0),
        )?)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn reconcile_unconfirmed_claude_goal(
        &self,
        input: &Instruction,
        local: i64,
        attempt: Uuid,
        native: &str,
        scope: &str,
        require_later_status: bool,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        anyhow::ensure!(
            !super::stopping::fenced_on(&tx, input.target)?
                && !super::maintenance_writer_held_on(&tx, input.target)?
                && crate::interaction::native_claude_goal(&input.text)
                && !crate::interaction::native_claude_goal_control(&input.text),
            "Topic is held or the retained input is not a new goal command"
        );
        let changed = tx.execute(
            "UPDATE interaction_instructions AS i
             SET doc=json_set(doc,'$.native_claude_goal_boundary',
                 json_object('native',?4,'turn',?3,'attempt',?5))
             WHERE id=?1 AND phase='uncertain' AND session_id=?2
               AND json_extract(doc,'$.local_turn')=?3 AND json_extract(doc,'$.native_thread')=?4
               AND json_type(doc,'$.native_claude_goal_boundary') IS NULL
               AND (NOT ?8 OR (
                   json_extract(doc,'$.native_input_accepted')=1
                   AND EXISTS(SELECT 1 FROM turns status JOIN turns prior ON prior.id=?3
                       JOIN bot_state root ON root.key='execution_root:'||status.id
                       JOIN interaction_instructions si ON root.value=json_quote(si.id)
                       WHERE status.session_id=?2 AND status.id>?3
                         AND status.from_user_id=prior.from_user_id
                         AND status.native_thread_id=?4 AND status.execution_native_scope=?7
                         AND status.execution_generation=prior.execution_generation
                         AND status.execution_body=prior.execution_body
                         AND status.execution_harness='claude' AND status.status='completed'
                         AND status.prompt='/goal' AND length(trim(status.assistant_text))>0
                         AND status.resident_attempt IS NOT NULL
                         AND si.session_id=?2 AND si.phase='accepted'
                         AND json_extract(si.doc,'$.local_turn')=status.id)))
               AND EXISTS(SELECT 1 FROM bot_state WHERE key='execution_root:'||?3 AND value=json_quote(?1))
               AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?6)
               AND EXISTS(SELECT 1 FROM turns t
                   JOIN sessions s ON s.id=t.session_id AND s.creator_user_id=t.from_user_id
                   JOIN users u ON u.tg_user_id=t.from_user_id AND u.allowed=1
                   JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
                   WHERE t.id=?3 AND t.session_id=?2 AND t.native_thread_id=?4
                     AND t.resident_attempt=?5 AND t.execution_native_scope=?7
                     AND t.execution_harness='claude' AND t.status='failed' AND s.busy=0)
               AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.session_id=?2
                   AND (t.status='running' OR (t.id>?3 AND t.native_thread_id IS NOT NULL
                     AND (t.native_thread_id<>?4 OR t.execution_native_scope IS NOT ?7))))",
            params![input.id,input.target_session,local,native,attempt.to_string(),self.instance_id,scope,require_later_status],
        )?;
        anyhow::ensure!(
            changed == 1,
            "Native goal attempt or selected topic changed"
        );
        tx.commit()?;
        Ok(())
    }

    /// A pipe worker that exited without a verified outcome after its native
    /// exposure. Gateway killed and reaped the worker's whole process group
    /// before this call, so no process of that attempt can write to the native
    /// session again. The original stays uncertain and is never replayed; the
    /// recorded boundary only lets the next distinct original resume the same
    /// native session (as the resident worker's retirement receipts do).
    pub(crate) fn reconcile_reaped_claude_writer(
        &self,
        input: &Instruction,
        local: i64,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if super::stopping::fenced_on(&tx, input.target)?
            || super::maintenance_writer_held_on(&tx, input.target)?
        {
            return Ok(false);
        }
        let changed = tx.execute(
            "UPDATE interaction_instructions AS i
             SET doc=json_set(doc,
                 CASE WHEN coalesce(json_extract(doc,'$.native_input_accepted'),0)=1
                      THEN '$.native_claude_sdk_abort_observed'
                      ELSE '$.native_claude_collector_abort_boundary' END,
                 json_object('native',json_extract(doc,'$.native_thread'),'turn',?3,
                             'attempt',NULL,'proof','process_group_reaped'))
             WHERE id=?1 AND phase='uncertain' AND session_id=?2
               AND json_extract(doc,'$.local_turn')=?3
               AND (coalesce(json_extract(doc,'$.native_input_accepted'),0)=1
                    OR json_extract(doc,'$.native_turn') IS NULL)
               AND json_type(doc,'$.native_claude_sdk_abort_observed') IS NULL
               AND json_type(doc,'$.native_claude_collector_abort_boundary') IS NULL
               AND json_type(doc,'$.native_claude_resume_fenced') IS NULL
               AND EXISTS(SELECT 1 FROM bot_state WHERE key='execution_root:'||?3 AND value=json_quote(?1))
               AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?4)
               AND EXISTS(SELECT 1 FROM turns t
                   WHERE t.id=?3 AND t.session_id=?2 AND t.execution_harness='claude'
                     AND t.status='failed' AND t.resident_attempt IS NULL
                     AND t.native_thread_id=json_extract(i.doc,'$.native_thread')
                     AND t.execution_native_scope IS NOT NULL)
               AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.session_id=?2
                   AND (t.status='running' OR (t.id>?3 AND t.native_thread_id IS NOT NULL)))",
            params![input.id, input.target_session, local, self.instance_id],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn reconcile_retired_claude(
        &self,
        input: &Instruction,
        local: i64,
        attempt: Uuid,
        native: &str,
        scope: &str,
        boundary: &str,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        anyhow::ensure!(
            !super::stopping::fenced_on(&tx, input.target)?
                && !super::maintenance_writer_held_on(&tx, input.target)?,
            "Topic is held"
        );
        let marker = format!("$.{boundary}");
        let changed = tx.execute(
            "UPDATE interaction_instructions AS i
             SET doc=json_set(doc,?8,json_object('native',?4,'turn',?3,'attempt',?5))
             WHERE id=?1 AND phase='uncertain' AND session_id=?2
               AND json_extract(doc,'$.local_turn')=?3 AND json_extract(doc,'$.native_thread')=?4
               AND CASE ?9
                 WHEN 'native_claude_quota_resume_observed' THEN json_type(doc,'$.subscription_limit')='object'
                 WHEN 'native_claude_sdk_abort_observed' THEN json_extract(doc,'$.native_input_accepted')=1
                 WHEN 'native_claude_collector_abort_boundary' THEN coalesce(json_extract(doc,'$.native_input_accepted'),0)=0
                     AND json_extract(doc,'$.native_turn') IS NULL
                 ELSE 0 END
               AND json_type(doc,?8) IS NULL
               AND EXISTS(SELECT 1 FROM bot_state WHERE key='execution_root:'||?3 AND value=json_quote(?1))
               AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?6)
               AND EXISTS(SELECT 1 FROM turns t
                   JOIN sessions s ON s.id=t.session_id AND s.creator_user_id=t.from_user_id
                   JOIN users u ON u.tg_user_id=t.from_user_id AND u.allowed=1
                   JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
                   WHERE t.id=?3 AND t.session_id=?2 AND t.native_thread_id=?4
                       AND t.resident_attempt=?5 AND t.execution_native_scope=?7 AND t.execution_harness='claude'
                       AND t.status='failed' AND s.busy=0)
               AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.session_id=?2
                   AND (t.status='running' OR (t.id>?3 AND t.native_thread_id IS NOT NULL)))",
            params![input.id, input.target_session, local, native, attempt.to_string(),self.instance_id,scope,marker,boundary],
        )?;
        anyhow::ensure!(changed == 1, "SDK turn or selected topic changed");
        tx.commit()?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn reconcile_interrupted_claude_console(
        &self,
        input: &Instruction,
        local: i64,
        attempt: Uuid,
        native: &str,
        accepted: &[Uuid],
        uncertain: &[Uuid],
        stop: Option<Uuid>,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        anyhow::ensure!(
            !accepted.is_empty()
                && !super::stopping::fenced_on(&tx, input.target)?
                && !super::maintenance_writer_held_on(&tx, input.target)?,
            "Topic is held or has no accepted corrections"
        );
        for (id, phase) in accepted
            .iter()
            .map(|id| (id, Phase::Accepted))
            .chain(uncertain.iter().map(|id| (id, Phase::Uncertain)))
        {
            let correction =
                super::interaction::instruction_on(&tx, &id.to_string(), input.human_id)?
                    .context("Missing retained correction")?;
            anyhow::ensure!(
                correction.id != input.id
                    && correction.phase == phase
                    && correction.target_session == input.target_session
                    && correction.local_turn == Some(local)
                    && correction.native_thread.as_deref() == Some(native),
                "An interrupted correction changed"
            );
        }
        let audit = json!({"attempt":attempt,"acceptedCorrections":accepted,
            "uncertainCorrections":uncertain,"stop":stop,"reply":"unconfirmed"});
        let changed = tx.execute(
            "UPDATE interaction_instructions AS i SET phase='cancelled',
                doc=json_set(doc,'$.phase','cancelled','$.native_interrupt_confirmed',json('true'),
                             '$.console_interrupt_reconciliation',json(?7))
             WHERE id=?1 AND phase='uncertain' AND session_id=?2
               AND json_extract(doc,'$.local_turn')=?3 AND json_extract(doc,'$.native_thread')=?4
               AND json_extract(doc,'$.native_input_accepted')=1
               AND EXISTS(SELECT 1 FROM bot_state WHERE key='execution_root:'||?3 AND value=json_quote(?1))
               AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?6)
               AND EXISTS(SELECT 1 FROM turns t
                   JOIN sessions s ON s.id=t.session_id AND s.creator_user_id=t.from_user_id
                   JOIN users u ON u.tg_user_id=t.from_user_id AND u.allowed=1
                   JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
                   WHERE t.id=?3 AND t.session_id=?2 AND t.native_thread_id=?4
                       AND t.resident_attempt=?5 AND t.execution_harness='claude'
                       AND t.status='failed' AND s.busy=0)
               AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.session_id=?2
                   AND (t.status='running' OR (t.id>?3 AND t.native_thread_id IS NOT NULL)))",
            params![input.id, input.target_session, local, native, attempt.to_string(),
                self.instance_id, audit.to_string()],
        )?;
        anyhow::ensure!(
            changed == 1,
            "Interrupted console attempt or selected topic changed"
        );
        if let Some(stop) = stop {
            let settled = tx.execute(
                "UPDATE interaction_instructions
                 SET phase='cancelled', doc=json_set(doc,'$.phase','cancelled',
                    '$.console_interrupt_reconciliation',json(?4))
                 WHERE id=?1 AND session_id=?2 AND phase IN ('queued','retained_unsent')
                   AND json_extract(doc,'$.sequence')>?3
                   AND COALESCE(json_extract(doc,'$.native_input_accepted'),0)=0",
                params![
                    stop.to_string(),
                    input.target_session,
                    input.sequence,
                    audit.to_string()
                ],
            )?;
            anyhow::ensure!(settled == 1, "The withdrawn stop order changed");
        }
        tx.commit()?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn reconcile_unanswered_console_correction(
        &self,
        correction: &Instruction,
        root: &str,
        local: i64,
        attempt: Uuid,
        receipt: &ConsoleUnansweredReceipt,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = super::interaction::instruction_on(&tx, &correction.id, correction.human_id)?
            .context("Retained correction missing")?;
        let native = receipt.session_id.to_string();
        anyhow::ensure!(
            current.local_turn == Some(local)
                && current.phase == Phase::Accepted
                && current.native_thread.as_deref() == Some(native.as_str())
                && current.id == receipt.input_id.to_string()
                && current.id != root
                && super::session_requests::current_bound_turn_on(&tx, &current)?
                && !super::stopping::fenced_on(&tx, current.target)?
                && !super::maintenance_writer_held_on(&tx, current.target)?,
            "Retained correction or topic maintenance changed"
        );
        let audit = json!({"correction":current.id,"nativeSession":native,
            "nativeUserMessage":receipt.root_id,"attempt":attempt,"reply":"unconfirmed"});
        let changed = tx.execute(
            "UPDATE interaction_instructions
             SET doc=json_set(json_remove(doc,'$.native_claude_resume_fenced'),
                 '$.native_claude_resume_reconciliation',json(?7))
             WHERE id=?1 AND phase='accepted' AND session_id=?2
               AND json_extract(doc,'$.local_turn')=?3 AND json_extract(doc,'$.native_thread')=?4
               AND json_extract(doc,'$.native_claude_resume_fenced')=1
               AND EXISTS(SELECT 1 FROM bot_state WHERE key='execution_root:'||?3 AND value=json_quote(?1))
               AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?6)
               AND EXISTS(SELECT 1 FROM turns t
                   JOIN sessions s ON s.id=t.session_id AND s.creator_user_id=t.from_user_id
                   JOIN users u ON u.tg_user_id=t.from_user_id AND u.allowed=1
                   JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
                   WHERE t.id=?3 AND t.session_id=?2 AND t.native_thread_id=?4
                       AND t.resident_attempt=?5 AND t.execution_harness='claude'
                       AND t.status='completed' AND s.busy=0)
               AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.session_id=?2
                   AND (t.status='running' OR (t.id>?3 AND t.native_thread_id IS NOT NULL)))",
            params![root, current.target_session, local, native, attempt.to_string(), self.instance_id, audit.to_string()],
        )?;
        anyhow::ensure!(
            changed == 1,
            "Console continuity fence no longer matches the retired attempt"
        );
        tx.commit()?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn recover_late_claude_correction(
        &self,
        input: &Instruction,
        root: &str,
        local: i64,
        attempt: Uuid,
        receipt: &ConsoleTerminalReceipt,
    ) -> Result<Vec<Delivery>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = super::interaction::instruction_on(&tx, &input.id, input.human_id)?
            .context("Retained correction missing")?;
        let native = receipt.session_id.to_string();
        let source = super::routing::source_on(&tx, &current.id, current.human_id)?;
        anyhow::ensure!(
            current.id == receipt.input_id.to_string()
                && current.id != root
                && current.local_turn == Some(local)
                && current.native_thread.as_deref() == Some(native.as_str())
                && current.phase == Phase::Uncertain
                && current.native_turn.is_none()
                && source.update_id.is_some()
                && source.channel.starts_with("telegram:")
                && source.origin.chat_id == current.target.chat_id
                && source.origin.thread_id == current.target.thread_id
                && !receipt.text.trim().is_empty()
                && receipt.text.len() <= 65000
                && receipt.root_id != receipt.answer_id
                && receipt.answer_id != receipt.terminal_id
                && !super::stopping::fenced_on(&tx, current.target)?
                && !super::maintenance_writer_held_on(&tx, current.target)?,
            "Retained correction or selected topic changed"
        );
        let audit = json!({"correction":current.id,"nativeSession":native,"attempt":attempt,
            "nativeUserMessage":receipt.root_id,"nativeAnswer":receipt.answer_id,"terminal":receipt.terminal_id});
        let changed = tx.execute(
            "UPDATE interaction_instructions
             SET doc=json_set(json_remove(doc,'$.native_claude_resume_fenced'),
                 '$.native_claude_resume_reconciliation',json(?8))
             WHERE id=?1 AND phase='accepted' AND session_id=?2
                 AND json_extract(doc,'$.native_claude_resume_fenced')=1
                 AND EXISTS(SELECT 1 FROM bot_state WHERE key='execution_root:'||?3 AND value=json_quote(?1))
                 AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?6)
                 AND EXISTS(SELECT 1 FROM turns t JOIN sessions s ON s.id=t.session_id
                    JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
                    JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
                    WHERE t.id=?3 AND s.id=?2 AND s.creator_user_id=?7 AND s.busy=0
                        AND t.native_thread_id=?4 AND t.resident_attempt=?5 AND t.status='completed'
                        AND t.execution_harness='claude')
                 AND NOT EXISTS(SELECT 1 FROM turns newer WHERE newer.session_id=?2 AND newer.id>?3
                    AND (newer.status='running' OR (newer.native_thread_id IS NOT NULL
                        AND newer.native_thread_id<>?4)))",
            params![root,current.target_session,local,native,attempt.to_string(),self.instance_id,current.human_id,audit.to_string()],
        )?;
        anyhow::ensure!(changed == 1, "Retired command fence changed");
        // Keep the command's original reply. Only the late correction owns this final.
        let anchor = format!("gateway:claude:{}", current.id);
        super::interaction::transport_on(
            &tx,
            &current.id,
            current.human_id,
            local,
            Phase::Accepted,
            Some(&anchor),
        )?;
        let deliveries = super::routing::result_on(
            &tx,
            &self.instance_id,
            &current.id,
            current.human_id,
            local,
            &native,
            &anchor,
            &receipt.answer_id.to_string(),
            &receipt.text,
            true,
            true,
        )?;
        tx.commit()?;
        Ok(deliveries)
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_routed_portable_inner(
        &self,
        input: &Instruction,
        local: i64,
        outcome: &Value,
        projection_entry: Option<SessionKey>,
        artifact_job: Option<&Value>,
        recovery: Option<(Uuid, &ConsoleTerminalReceipt)>,
        closed_resident: bool,
    ) -> Result<Vec<Delivery>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let mut tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = super::interaction::instruction_on(&tx, &input.id, input.human_id)?
            .context("Routed input missing")?;
        anyhow::ensure!(
            current.local_turn == Some(local),
            "Retained routed attempt changed"
        );
        if closed_resident {
            let attempt = outcome["residentAttempt"]
                .as_str()
                .context("Missing resident attempt")?;
            let native = outcome["sessionId"]
                .as_str()
                .context("Missing native session")?;
            let scope = outcome["residentPreparedScope"]
                .as_str()
                .context("Missing prepared scope")?;
            let cursor = outcome["residentOutputCursor"]
                .as_u64()
                .context("Missing terminal cursor")?;
            let valid: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM turns t
                 JOIN sessions s ON s.id=t.session_id AND s.creator_user_id=t.from_user_id
                 JOIN users u ON u.tg_user_id=t.from_user_id AND u.allowed=1
                 JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
                 JOIN bot_state b ON b.key='execution_root:'||t.id AND b.value=json_quote(?7)
                 WHERE t.id=?1 AND t.session_id=?2 AND t.from_user_id=?3 AND t.resident_attempt=?4
                   AND t.native_thread_id=?5 AND t.execution_native_scope=?6
                   AND t.execution_harness='claude' AND t.status='running' AND t.resident_output_cursor<?8
                   AND NOT EXISTS(SELECT 1 FROM turns peer WHERE peer.session_id=t.session_id AND peer.id<>t.id
                       AND (peer.status='running' OR (peer.id>t.id AND peer.native_thread_id IS NOT NULL)))
                   AND NOT EXISTS(SELECT 1 FROM interaction_instructions correction
                       WHERE correction.session_id=t.session_id AND correction.id<>?7
                         AND json_extract(correction.doc,'$.local_turn')=t.id
                         AND (correction.phase<>'accepted' OR correction.id NOT IN (SELECT value FROM json_each(?9)))))",
                params![local, current.target_session, current.human_id, attempt, native, scope, current.id,
                    cursor, outcome["steerSubmitted"].to_string()],
                |row| row.get(0),
            )?;
            anyhow::ensure!(
                valid
                    && current.phase == Phase::Uncertain
                    && current.native_input_accepted
                    && current.native_thread.as_deref() == Some(native)
                    && outcome["phase"] == "completed",
                "Closed console outcome no longer matches the retained execution"
            );
        }
        if let Some((attempt, receipt)) = recovery {
            let native = receipt.session_id.to_string();
            anyhow::ensure!(
                receipt.input_id.to_string() == current.id
                    && current.native_thread.as_deref() == Some(native.as_str())
                    && !receipt.text.trim().is_empty()
                    && receipt.text.len() <= 65000
                    && receipt.root_id != receipt.answer_id
                    && receipt.answer_id != receipt.terminal_id
                    && current
                        .target_execution
                        .as_ref()
                        .is_some_and(|binding| binding.harness == Harness::Claude),
                "Claude terminal receipt changed its original or native session"
            );
            let valid: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM turns t
                 JOIN sessions s ON s.id=t.session_id AND s.creator_user_id=t.from_user_id
                 JOIN users u ON u.tg_user_id=t.from_user_id AND u.allowed=1
                 JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
                 WHERE t.id=?1 AND t.from_user_id=?2 AND t.resident_attempt=?3 AND t.native_thread_id=?4
                   AND t.execution_harness='claude' AND t.status='failed' AND s.busy=0
                   AND NOT EXISTS(SELECT 1 FROM turns newer
                     WHERE newer.session_id=s.id AND newer.id>t.id
                     AND (newer.native_thread_id IS NOT NULL OR newer.status='running'))
                   AND NOT EXISTS(SELECT 1 FROM interaction_instructions correction
                     WHERE correction.session_id=s.id AND correction.id<>?5
                     AND json_extract(correction.doc,'$.local_turn')=t.id))",
                params![local, input.human_id, attempt.to_string(), native, current.id],
                |row| row.get(0),
            )?;
            if current.phase == Phase::Accepted {
                let recorded: bool = tx.query_row(
                    "SELECT coalesce(json_extract(doc,'$.console_terminal_recovery.terminal')=?2,0)
                     FROM interaction_instructions WHERE id=?1",
                    params![current.id, receipt.terminal_id.to_string()],
                    |row| row.get(0),
                )?;
                anyhow::ensure!(
                    recorded,
                    "Claude terminal recovery already settled differently"
                );
                return Ok(Vec::new());
            }
            anyhow::ensure!(
                current.phase == Phase::Uncertain && valid,
                "Claude terminal recovery no longer matches the retained execution"
            );
        }
        let reply = match (current.phase, outcome["phase"].as_str()) {
            (Phase::Submitting, Some("completed"))
                if current.native_thread.as_deref() == outcome["sessionId"].as_str() =>
            {
                Some(
                    outcome["text"]
                        .as_str()
                        .context("Routed native reply missing")?,
                )
            }
            (Phase::Uncertain, Some("completed")) if recovery.is_some() || closed_resident => {
                outcome["text"].as_str()
            }
            (Phase::Submitting | Phase::Queued | Phase::Cancelled, _) => None,
            _ => bail!("Routed native attempt already settled"),
        };
        let limit = (current.phase == Phase::Submitting
            && current.native_thread.as_deref() == outcome["sessionId"].as_str()
            && current
                .target_execution
                .as_ref()
                .is_some_and(|binding| match binding.harness {
                    Harness::Claude => true,
                    Harness::Qwen => {
                        outcome["terminalObserved"] == true
                            && (outcome["workObserved"].is_null()
                                || outcome["workObserved"] == true)
                    }
                    // agy reports a refusal before work only when the prompt
                    // carried no native activity at all; it is bound for one
                    // continuation and has no submitted correction.
                    Harness::Antigravity => {
                        outcome["terminalObserved"] == true
                            && (outcome["workObserved"].is_null()
                                || outcome["workObserved"] == true
                                || (outcome["workObserved"] == false
                                    && outcome["quotaResumeBound"] == true
                                    && outcome["steerSubmitted"]
                                        .as_array()
                                        .is_some_and(Vec::is_empty)))
                    }
                    Harness::Muse => {
                        let command = outcome["commandId"]
                            .as_str()
                            .and_then(|id| Uuid::parse_str(id).ok());
                        command.is_some()
                            && command == current.native_muse_command_id
                            && outcome["terminalObserved"] == true
                    }
                    _ => false,
                }))
        .then(|| crate::interaction::SubscriptionLimit::from_worker(outcome))
        .flatten();
        let mut deliveries = Vec::new();
        let mut exchange_inputs = Vec::new();
        if current.phase == Phase::Submitting
            && matches!(outcome["phase"].as_str(), Some("completed" | "interrupted"))
            && current
                .target_execution
                .as_ref()
                .is_some_and(|binding| binding.harness == Harness::Claude)
            && current.native_thread.as_deref() == outcome["sessionId"].as_str()
            && let Some(cancelled) = outcome["cancelled"].as_array()
        {
            for id in cancelled {
                let id = id.as_str().context("Invalid cancelled correction")?;
                let steer = super::interaction::instruction_on(&tx, id, input.human_id)?
                    .context("Cancelled correction missing")?;
                anyhow::ensure!(
                    steer.phase == Phase::Steering
                        && steer.local_turn == Some(local)
                        && steer.native_thread == current.native_thread,
                    "Claude cancelled correction does not match the retained native turn"
                );
                super::interaction::transport_on(
                    &tx,
                    id,
                    input.human_id,
                    local,
                    Phase::Cancelled,
                    None,
                )?;
            }
        }
        if let Some(text) = reply {
            let native = current
                .native_thread
                .as_deref()
                .context("Routed native writer missing")?;
            // Portable adapters bound a discrete exchange, not a Codex turn.
            // Reserve a Gateway turn anchor qualified by the selected harness.
            let harness = current
                .target_execution
                .as_ref()
                .context("Routed harness is missing")?
                .harness;
            let anchor = format!("gateway:{}:{}", harness.name(), input.id);
            super::interaction::transport_on(
                &tx,
                &input.id,
                input.human_id,
                local,
                Phase::Accepted,
                Some(&anchor),
            )?;
            let mut followups = Vec::new();
            let mut covered_steers = 0;
            if let Some(results) = outcome["steerResults"].as_array() {
                for result in results {
                    let ids = result["ids"]
                        .as_array()
                        .context("Claude result lacks steer IDs")?;
                    covered_steers += ids.len();
                    let selected = ids
                        .last()
                        .and_then(Value::as_str)
                        .context("Claude result lacks its final steer ID")?;
                    let reply = result["text"].as_str();
                    let result_anchor = if reply.is_some() {
                        format!("gateway:{}:{selected}", harness.name())
                    } else {
                        anchor.clone()
                    };
                    for id in ids {
                        let id = id.as_str().context("Invalid Claude steer ID")?;
                        let steered = super::interaction::instruction_on(&tx, id, input.human_id)?
                            .context("Claude steer input missing")?;
                        anyhow::ensure!(
                            (steered.phase == Phase::Steering
                                || (steered.phase == Phase::Accepted
                                    && steered.native_turn.as_deref()
                                        == Some(result_anchor.as_str())))
                                && steered.target_execution == current.target_execution
                                && steered.native_thread.as_deref() == Some(native)
                                && steered.local_turn == Some(local),
                            "Claude steering receipt does not match the retained input"
                        );
                        let incorporated = super::interaction::transport_on(
                            &tx,
                            id,
                            input.human_id,
                            local,
                            Phase::Accepted,
                            Some(&result_anchor),
                        )?;
                        if let Some(entry) = projection_entry {
                            super::topic_publications::accepted_portable_original_on(
                                &tx,
                                &incorporated,
                                local,
                                entry,
                            )?;
                        }
                    }
                    if let Some(reply) = reply {
                        followups.push((selected, result_anchor, reply));
                    }
                }
            }
            deliveries = super::routing::result_on(
                &tx,
                &self.instance_id,
                &input.id,
                input.human_id,
                local,
                native,
                &anchor,
                "final",
                text,
                true,
                true,
            )?;
            exchange_inputs.push(current.clone());
            for (selected, result_anchor, reply) in followups {
                deliveries.extend(super::routing::result_on(
                    &tx,
                    &self.instance_id,
                    selected,
                    input.human_id,
                    local,
                    native,
                    &result_anchor,
                    "final",
                    reply,
                    true,
                    true,
                )?);
                if let Some(steered) =
                    super::interaction::instruction_on(&tx, selected, input.human_id)?
                {
                    exchange_inputs.push(steered);
                }
            }
            if let Some(job) = artifact_job {
                let final_anchor: String = tx.query_row(
                    "SELECT native_turn FROM interaction_native_messages WHERE local_turn=?1
                     AND native_thread=?2 AND item_id='final' ORDER BY rowid DESC LIMIT 1",
                    params![local, native],
                    |row| row.get(0),
                )?;
                let mut job = job.clone();
                job["output"]["native"] = json!(native);
                job["output"]["turn"] = json!(final_anchor);
                job["output"]["item"] = json!("final");
                job["portable_projection"] = json!(true);
                super::artifacts::artifact_job_stage_on(&tx, local, input.human_id, &job)?;
            }
            let live_steers: usize = if harness == Harness::Claude {
                tx.query_row(
                    "SELECT count(DISTINCT i.id) FROM interaction_instructions i
                     JOIN interaction_results z ON z.local_turn=?1 AND z.native_turn=?2
                        AND z.item_id LIKE ('claude-correction:'||i.id||':%')
                     WHERE i.session_id=?3 AND json_extract(i.doc,'$.local_turn')=?1 AND i.id<>?4",
                    params![local, anchor, current.target_session, input.id],
                    |r| r.get(0),
                )?
            } else {
                0
            };
            // Only a correction Claude took can still be working in the
            // session. One it never confirmed is uncertain by itself.
            let taken_steers: usize = if outcome["steerSubmitted"].is_array() {
                tx.query_row(
                    "SELECT count(*) FROM json_each(?1) sent JOIN interaction_instructions i
                       ON i.id=sent.value AND i.session_id=?2 AND i.phase='accepted'
                        AND json_extract(i.doc,'$.local_turn')=?3",
                    params![
                        outcome["steerSubmitted"].to_string(),
                        current.target_session,
                        local
                    ],
                    |r| r.get(0),
                )?
            } else {
                0
            };
            if harness == Harness::Claude && taken_steers > covered_steers + live_steers {
                tx.execute(
                    "UPDATE interaction_instructions
                    SET doc=json_set(doc,'$.native_claude_resume_fenced',json('true')) WHERE id=?1",
                    [&input.id],
                )?;
            }
        } else if current.phase == Phase::Submitting
            && outcome["phase"] == "interrupted"
            && current.target_execution.as_ref().is_some_and(|binding| {
                matches!(
                    binding.harness,
                    Harness::Claude
                        | Harness::Antigravity
                        | Harness::Goose
                        | Harness::Qwen
                        | Harness::MiniMax
                )
            })
            && current.native_thread.as_deref() == outcome["sessionId"].as_str()
        {
            super::interaction::transport_on(
                &tx,
                &input.id,
                input.human_id,
                local,
                Phase::Cancelled,
                None,
            )?;
            tx.execute("UPDATE interaction_instructions SET doc=json_set(doc,'$.native_interrupt_confirmed',json('true')) WHERE id=?1",
                [&input.id])?;
        } else if current.phase != Phase::Cancelled {
            let phase = match current.phase {
                Phase::Queued => Phase::RetainedUnsent,
                _ if !current.native_input_accepted
                    && (outcome["phase"] == "not_submitted"
                        || (limit.is_some()
                            && crate::interaction::SubscriptionLimit::refused_before_work(
                                outcome,
                            ))) =>
                {
                    Phase::Rejected
                }
                _ => Phase::Uncertain,
            };
            super::interaction::transport_on(&tx, &input.id, input.human_id, local, phase, None)?;
            if phase == Phase::Rejected {
                super::model_activation::refund_on(&tx, local)?;
            }
            if phase == Phase::Uncertain
                && outcome["phase"] == "uncertain"
                && outcome["reason"] == "native_tool_declined_without_reply"
                && current.native_input_accepted
                && current.native_thread.as_deref() == outcome["sessionId"].as_str()
                && current
                    .target_execution
                    .as_ref()
                    .is_some_and(|binding| binding.harness == Harness::Antigravity)
            {
                tx.execute(
                    "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_tool_declined',json('true')) WHERE id=?1",
                    [&input.id],
                )?;
            }
            if let Some(limit) = limit {
                tx.execute(
                    "UPDATE interaction_instructions
                    SET doc=json_set(doc,'$.subscription_limit',json(?2)) WHERE id=?1",
                    params![input.id, serde_json::to_string(&limit)?],
                )?;
                super::topic_publications::claude_quota_notice_on(&tx, &input.id, local, &limit)?;
                if phase == Phase::Rejected {
                    let scope = tx.savepoint()?;
                    match super::session_requests::holds::rehold_quota_refusal_on(
                        &scope,
                        &self.instance_id,
                        &current,
                        outcome,
                        &limit,
                    ) {
                        Ok(()) => scope.commit()?,
                        Err(_) => {
                            scope.finish()?;
                            tracing::warn!(
                                "Quota rejection retained; no automatic rehold was committed"
                            );
                        }
                    }
                }
                // A request not retained by the quota hold returns now. Only a
                // rejected turn is known to have been refused before any work.
                super::session_requests::holds::mark_quota_return_on(
                    &tx,
                    &current.id,
                    phase == Phase::Rejected,
                )?;

                let before_work = matches!(phase, Phase::Rejected | Phase::Uncertain)
                    && outcome["quotaResumeBound"] == true
                    && crate::interaction::SubscriptionLimit::refused_before_work(outcome)
                    && outcome["steerSubmitted"]
                        .as_array()
                        .is_some_and(Vec::is_empty);
                let accepted_terminal = phase == Phase::Uncertain
                    && outcome["phase"] == "subscription_limited"
                    && outcome["terminalObserved"] == true
                    && current.native_input_accepted
                    && current
                        .target_execution
                        .as_ref()
                        .is_some_and(|binding| binding.harness == Harness::Claude)
                    && current.native_thread.as_deref() == outcome["sessionId"].as_str()
                    && outcome["steerSubmitted"].is_array()
                    && tx.query_row(
                        "SELECT NOT EXISTS(SELECT 1 FROM json_each(?1) sent
                         WHERE NOT EXISTS(SELECT 1 FROM interaction_instructions i
                           WHERE i.id=sent.value AND i.session_id=?2 AND i.phase='accepted'
                             AND json_extract(i.doc,'$.local_turn')=?3
                             AND json_extract(i.doc,'$.native_thread')=?4))",
                        params![
                            outcome["steerSubmitted"].to_string(),
                            current.target_session,
                            local,
                            current.native_thread
                        ],
                        |row| row.get::<_, bool>(0),
                    )?;
                if (before_work || accepted_terminal)
                    && let Some(native) = current.native_thread.as_deref()
                {
                    // This qualifies the binding for a different original.
                    // It neither settles this input nor authorizes replay.
                    tx.execute(
                        "UPDATE interaction_instructions
                         SET doc=json_set(doc,'$.native_claude_quota_resume_observed',json_object('native',?2,'turn',?3)) WHERE id=?1",
                        params![input.id, native, local],
                    )?;
                    let portable = current.target_execution.as_ref().is_some_and(|binding| {
                        matches!(binding.harness, Harness::Muse | Harness::Antigravity)
                    });
                    if before_work
                        && let Some(profile) = outcome["gatewayQuotaRecoveryProfile"].as_str()
                        && (matches!(limit.window.as_deref(), Some("five_hour" | "seven_day"))
                            || (portable && limit.window.as_deref() == Some("provider_tier")))
                        && limit
                            .resets_at
                            .is_some_and(|reset| reset > Utc::now().timestamp())
                    {
                        tx.execute(
                            "UPDATE interaction_instructions
                            SET doc=json_set(doc,'$.quota_recovery.profile',?2) WHERE id=?1",
                            params![input.id, profile],
                        )?;
                    }
                }
            }
        }
        // The messages that joined this turn's prompt settle as the root did
        // when it was answered, interrupted or left uncertain.
        let settled = super::interaction::instruction_on(&tx, &input.id, input.human_id)?
            .context("Routed input missing")?;
        for joined in agy_batch_on(&tx, &settled, local)? {
            // Refused before any work or never submitted: nothing a human
            // sent ends rejected or retained because the turn it joined was.
            if matches!(settled.phase, Phase::Rejected | Phase::RetainedUnsent) {
                if matches!(joined.phase, Phase::Queued | Phase::Submitting) {
                    requeue_joined_on(&tx, &joined)?;
                }
                continue;
            }
            if !joins_settlement(joined.phase, settled.phase) {
                continue;
            }
            let anchor = settled
                .native_turn
                .as_deref()
                .filter(|_| settled.phase == Phase::Accepted);
            let joined = super::interaction::transport_on(
                &tx,
                &joined.id,
                input.human_id,
                local,
                settled.phase,
                anchor,
            )?;
            if settled.phase == Phase::Accepted
                && let Some(entry) = projection_entry
            {
                super::topic_publications::accepted_portable_original_on(
                    &tx, &joined, local, entry,
                )?;
            }
        }
        // Gateway's own account of a turn it could not finish: the stage and
        // certainty come from the exposure receipt this transaction reads.
        if let Some(failure) = outcome.get(crate::interaction::delivery_failure::OUTCOME_KEY) {
            let stage = match current.phase {
                Phase::Queued => "preparation",
                _ if current.native_input_accepted => "native_turn",
                _ => "native_submission",
            };
            let record = crate::interaction::delivery_failure::record(
                stage,
                failure["cause"].as_str(),
                failure["detail"].as_str().unwrap_or_default(),
                current.phase,
                current.native_input_accepted,
                Some(local),
            );
            tx.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.gateway_failure',json(?2)) WHERE id=?1",
                params![input.id, record.to_string()],
            )?;
        }
        if current.phase == Phase::Queued {
            let reason = match outcome["reason"].as_str() {
                Some(
                    reason @ ("muse_subscription_unconfirmed"
                    | "muse_subscription_credential_required"
                    | "muse_host_unavailable"
                    | "muse_native_session_unconfirmed"
                    | "gateway_submission_not_recorded"
                    | "topic_native_session_unavailable"
                    | "claude_resume_session_missing"
                    // Held for capacity or a busy console; shown to the human.
                    | "claude_pinned_subscription_scope_unavailable"
                    | "claude_pinned_subscription_unavailable"
                    // Held for an owner configuration fix; the session is kept.
                    | "claude_resume_scope_unproved"
                    | "claude_subscription_pool_unavailable"
                    | "console_quota_menu"
                    | "console_writer_busy"
                    | "console_permission_waiting"
                    | "console_workspace_busy"),
                ) => Some(reason),
                _ if crate::interaction::delivery_failure::failed(outcome) => {
                    Some("adapter_preparation_failed")
                }
                _ => None,
            };
            if let Some(reason) = reason {
                tx.execute(
                    "UPDATE interaction_instructions SET doc=json_set(doc,'$.preparation_failure',?2) WHERE id=?1",
                    params![input.id, reason],
                )?;
            }
            // The provider refused before native submission because it is
            // exhausted. Keep the evidence for the quota notice; the original
            // stays with this provider (docs/provider-quota.md).
            if outcome["phase"] == "not_submitted"
                && let Some(reason) = outcome["reason"]
                    .as_str()
                    .filter(|reason| super::provider_quota::exhaustion_reason(reason))
                && let Some(harness) = current.target_execution.as_ref().map(|b| b.harness)
            {
                // Workers report the next account reset in milliseconds.
                let resets = outcome["nextAccountReset"]
                    .as_i64()
                    .map(|ms| if ms > 100_000_000_000 { ms / 1000 } else { ms })
                    .filter(|reset| chrono::DateTime::from_timestamp(*reset, 0).is_some());
                tx.execute(
                    "UPDATE interaction_instructions SET doc=json_set(doc,'$.provider_exhausted',json(?2)) WHERE id=?1",
                    params![
                        input.id,
                        json!({"harness":harness.name(),"reason":reason,"resets_at":resets,
                            "observed_at":now_string()}).to_string()
                    ],
                )?;
            }
        }
        let missing = (outcome["reason"] == "claude_resume_session_missing")
            .then_some(&outcome["resumeUnavailable"]);
        let missing_scope =
            missing.map(|candidate| candidate["scope"].as_str().unwrap_or("resume_unavailable"));
        let missing_session = missing.and_then(|candidate| candidate["sessionId"].as_str());
        let missing_body = outcome
            .get("resumeUnavailableBody")
            .map(serde_json::to_string)
            .transpose()?;
        let context_unavailable = current.phase == Phase::Queued
            && outcome["phase"] == "not_submitted"
            && outcome["contextUnavailable"] == true
            && current
                .target_execution
                .as_ref()
                .is_some_and(|target| target.harness == Harness::Claude);
        if context_unavailable {
            tx.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.context_unavailable',json('true')) WHERE id=?1",
                [&input.id],
            )?;
        } else if current.context_unavailable {
            tx.execute(
                "UPDATE interaction_instructions SET doc=json_remove(doc,'$.context_unavailable') WHERE id=?1",
                [&input.id],
            )?;
        }
        let goal_control_unavailable = current.phase == Phase::Queued
            && outcome["phase"] == "not_submitted"
            && outcome["reason"] == "claude_goal_control_unavailable"
            && current
                .target_execution
                .as_ref()
                .is_some_and(|target| target.harness == Harness::Claude);
        if goal_control_unavailable {
            tx.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.goal_control_unavailable',json('true')) WHERE id=?1",
                [&input.id],
            )?;
        } else if current.goal_control_unavailable {
            tx.execute(
                "UPDATE interaction_instructions SET doc=json_remove(doc,'$.goal_control_unavailable') WHERE id=?1",
                [&input.id],
            )?;
        }
        if current.phase == Phase::Submitting || closed_resident {
            super::retain_claude_session_usage_on(&tx, local, outcome)?;
            super::retain_native_model_on(&tx, local, outcome)?;
        }
        if (current.phase == Phase::Submitting || closed_resident)
            && let Some(attempt) = outcome["residentAttempt"].as_str()
        {
            let cursor = outcome["residentOutputCursor"]
                .as_i64()
                .context("Resident worker outcome omitted its output position")?;
            anyhow::ensure!(
                tx.execute(
                    "UPDATE turns SET resident_output_cursor=?3
                 WHERE id=?1 AND resident_attempt=?2 AND resident_output_cursor<=?3",
                    params![local, attempt, cursor],
                )? == 1,
                "Resident outcome does not match the committed turn attempt"
            );
        }
        anyhow::ensure!(tx.execute("UPDATE turns SET status=?1,assistant_text=?2,completed_at=?3,
            execution_native_scope=coalesce(?5,execution_native_scope),
            native_thread_id=coalesce(?7,native_thread_id),execution_body=coalesce(?8,execution_body)
            WHERE id=?4 AND status=?9
              AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?6)",
            params![if reply.is_some() {"completed"} else {"failed"},reply,now_string(),local,missing_scope,self.instance_id,missing_session,missing_body,if recovery.is_some() {"failed"} else {"running"}])?==1,
            "Routed result writer changed");
        if reply.is_none() {
            super::turn_failure_guard::retain_failure_reason_on(&tx, local, outcome)?;
        }
        tx.execute(
            "UPDATE sessions SET busy=0 WHERE id=?1 AND NOT EXISTS (SELECT 1 FROM turns WHERE session_id=?1 AND status='running')",
            [input.target_session],
        )?;
        tx.execute(
            "DELETE FROM resident_controller_receipts WHERE turn_id=?1",
            [local],
        )?;
        super::topic_publications::completed_handoff_projection_on(&tx, input, local, &deliveries)?;
        super::topic_publications::handoff_turn_failed_on(&tx, local)?;
        if let Some(entry) = projection_entry {
            for original in exchange_inputs {
                super::topic_publications::portable_exchange_on(&tx, &original, local, entry)?;
            }
        }
        if let Some((attempt, receipt)) = recovery {
            let evidence = json!({"attempt":attempt, "root":receipt.root_id, "answer":receipt.answer_id,
                "terminal":receipt.terminal_id});
            tx.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.console_terminal_recovery',json(?2),
                    '$.native_input_accepted',json('true')) WHERE id=?1",
                params![current.id, evidence.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(deliveries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn resident_controller_requires_exact_and_confirmed_receipts_before_reuse() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: "synthetic original".into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let local = store.record_turn_started(session.id, &request).unwrap();
        let attempt = Uuid::new_v4().to_string();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET resident_attempt=?2 WHERE id=?1",
                params![local, attempt],
            )
            .unwrap();
        let frame = json!({"operation":"session_request","arguments":{"request_id":"synthetic"}});
        assert!(matches!(
            store
                .claim_resident_controller(local, &attempt, 1, &frame)
                .unwrap(),
            ResidentControllerClaim::Fresh
        ));
        assert!(matches!(
            store
                .claim_resident_controller(local, &attempt, 1, &frame)
                .unwrap(),
            ResidentControllerClaim::Unconfirmed
        ));
        assert!(
            store
                .claim_resident_controller(local, &attempt, 1, &json!({"operation":"different"}))
                .is_err()
        );
        let reply = json!({"type":"controller_reply","callId":1,"success":true,"text":"retained"});
        store
            .settle_resident_controller(local, &attempt, 1, &reply)
            .unwrap();
        assert!(
            matches!(store.claim_resident_controller(local, &attempt, 1, &frame).unwrap(),
            ResidentControllerClaim::Settled(retained) if retained == reply)
        );
        assert!(
            store
                .settle_resident_controller(local, &attempt, 1, &json!({}))
                .is_err()
        );
    }

    #[test]
    fn claude_interruption_survives_a_definite_pre_admission_quota_refusal() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let original = "Finish the review from the retained checkpoint.";
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: original.into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let interrupted = store.record_turn_started(session.id, &request).unwrap();
        let rejected = store.record_turn_started(session.id, &request).unwrap();
        let active = store.record_turn_started(session.id, &request).unwrap();
        let owner = json!({"beingRef":"being","embodimentId":"body","incarnationId":"current"});
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "UPDATE turns SET native_thread_id='claude-native', execution_harness='claude',
                execution_generation=(SELECT generation FROM conversation_entry_generations WHERE session_id=?1),
                execution_body=?2, status=CASE WHEN id=?3 THEN 'running' ELSE 'failed' END
             WHERE session_id=?1",
            params![session.id, owner.to_string(), active],
        ).unwrap();
        for (id, local, phase, channel, accepted) in [
            ("earlier", interrupted, "uncertain", "telegram:123", true),
            (
                "quota-refusal",
                rejected,
                "rejected",
                "local-session-result",
                false,
            ),
        ] {
            conn.execute(
                "INSERT INTO interaction_sources VALUES(?1,100,NULL,?2,?1,100,7,NULL,?3,?4)",
                params![
                    id,
                    channel,
                    json!({"text":original}).to_string(),
                    now_string()
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO interaction_instructions VALUES(?1,?1,?2,?3,?4,?5,?6)",
                params![
                    id,
                    session.id,
                    local,
                    phase,
                    json!({
                        "local_turn":local, "native_input_accepted":accepted,
                        "subscription_limit":{"window":"seven_day"},
                    })
                    .to_string(),
                    store.instance_id
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![format!("execution_root:{local}"), json!(id).to_string()],
            ).unwrap();
        }
        assert_eq!(
            claude_interruption_on(&conn, active, &owner).unwrap(),
            Some(json!({"turn":interrupted,"human":original})),
        );

        // Neither an uncertain intervening attempt nor a completed turn can be skipped.
        for (phase, status) in [("uncertain", "failed"), ("accepted", "completed")] {
            conn.execute(
                "UPDATE interaction_instructions SET phase=?1 WHERE id='quota-refusal'",
                [phase],
            )
            .unwrap();
            conn.execute(
                "UPDATE turns SET status=?1 WHERE id=?2",
                params![status, rejected],
            )
            .unwrap();
            assert_eq!(claude_interruption_on(&conn, active, &owner).unwrap(), None);
        }
    }

    #[test]
    fn quota_terminal_after_accepted_work_resumes_the_same_session_in_any_claude_topic() {
        // A turn accepted its original, did native work and then ended on a
        // provider quota terminal. With "all" selected the topic need not be
        // listed: the next original resumes the same native session at the
        // quota boundary, which lets the worker continue on another slot.
        use crate::interaction::{ForegroundEngine, InteractionConfig, ReturnRoute};
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,"claude_quota_resume_topics":"all",
            "targets":[{"topic_id":7,"name":"Design","harness":"claude"},
                       {"topic_id":9,"name":"Notes","harness":"codex"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))
        .unwrap();
        cfg.validate().unwrap();
        assert!(cfg.claude_quota_resume(7));
        assert!(
            !cfg.claude_quota_resume(1),
            "the integrating entry is never selected"
        );
        assert!(
            !cfg.claude_quota_resume(9),
            "only Claude-routed topics are selected"
        );
        assert_eq!(cfg.claude_quota_resume_candidates(), vec![7]);
        let (_, worker) = cfg.portable_route(key).unwrap();
        let owner =
            json!({"beingRef":being,"embodimentId":"embodiment:fixture","incarnationId":"current"});
        let native = "0a767c53-7740-4b98-8bab-f00b473602bb";
        let scope = "a".repeat(64);
        let admit = |update: i64, text: &str| {
            let source = SourceInput {
                channel: "telegram:123".into(),
                event_id: update.to_string(),
                update_id: Some(update),
                human_id: 100,
                target_sessions: vec![session.id],
                origin: ReturnRoute {
                    chat_id: 100,
                    thread_id: 7,
                    message_id: Some(update + 1),
                },
                text: text.into(),
                telegram_files: vec![],
                telegram_album_members: vec![],
                tribu_source: None,
                transcription: None,
            };
            let raw = json!({"update_id":update,"direct_human_text":true,"message":{
                "date":0,"message_id":update + 1,"message_thread_id":7,
                "from":{"id":100,"is_bot":false,"first_name":"Human"},
                "chat":{"id":100,"type":"supergroup"},"text":text}});
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT OR IGNORE INTO bot_state(key,value) VALUES('telegram_identity',?1)",
                [json!({"id":123}).to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES('stop_input_epoch:'||?1,'initial')",
                [update],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                VALUES(?1,?2,'processing',?3,?4)",
                params![update, raw.to_string(), store.instance_id, now_string()],
            )
            .unwrap();
            drop(conn);
            let (input, _) = store
                .interaction_admit_portable_topic(
                    &source,
                    key,
                    (ForegroundEngine::Claude, &worker.transport.source, false),
                    None,
                )
                .unwrap();
            let request = TurnRequest {
                session_key: key,
                from_user_id: 100,
                prompt: text.into(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            };
            let (local, _) = store
                .begin_routed_portable(&input, &request)
                .unwrap()
                .unwrap();
            (input, local)
        };
        let (input, local) = admit(41, "Keep building the itinerary.");
        assert!(
            store
                .expose_routed_portable(
                    &input,
                    local,
                    &owner,
                    &json!({"native_session_id":native,"native_session_scope":scope}),
                    false,
                    Default::default()
                )
                .unwrap()
        );
        assert!(
            store
                .record_routed_input_acceptance(&input, local, native, None, None)
                .unwrap()
        );
        let reset = Utc::now().timestamp() + 3600;
        store
            .finish_routed_portable(
                &input,
                local,
                &json!({"phase":"subscription_limited","sessionId":native,
                    "limit":{"window":"five_hour","resets_at":reset},
                    "terminalObserved":true,"workObserved":true,"quotaResumeBound":false,
                    "steerSubmitted":[]}),
                None,
                None,
            )
            .unwrap();
        let (phase, observed): (String, Option<String>) = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT phase,json_extract(doc,'$.native_claude_quota_resume_observed.native')
                 FROM interaction_instructions WHERE id=?1",
                [&input.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            (phase.as_str(), observed.as_deref()),
            ("uncertain", Some(native))
        );
        let (held, next) = admit(45, "Are you there?");
        let offered = store
            .routed_claude_continuations(next, &owner, false)
            .unwrap();
        assert_eq!(offered.len(), 1, "{offered:?}");
        assert_eq!(offered[0].session_id, native);
        assert_eq!(offered[0].scope, scope);
        assert!(offered[0].quota_boundary);
        // A worker that holds this original for a busy console keeps it
        // retained with the reason the human notice is chosen from.
        store
            .finish_routed_portable(
                &held,
                next,
                &json!({"phase":"not_submitted","reason":"console_writer_busy"}),
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            store
                .retained_portable_preparation_failure(&held.id, 100)
                .unwrap()
                .as_deref(),
            Some("console_writer_busy")
        );
    }

    #[test]
    fn muse_steer_receipt_takes_a_later_original_into_the_running_root() {
        use crate::interaction::{ForegroundEngine, InteractionConfig, ReturnRoute};
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":7,"name":"Muse","harness":"muse"}],
            "muse_foreground":{"interaction_direct":true,"worker_command":["/fixture/muse"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))
        .unwrap();
        cfg.validate().unwrap();
        let (_, worker) = cfg.portable_route(key).unwrap();
        let owner =
            json!({"beingRef":being,"embodimentId":"embodiment:fixture","incarnationId":"current"});
        let native = "018f0000-0000-7000-8000-00000000a001";
        let command = "018f0000-0000-7000-8000-0000000c0001";
        let workspace = session.cwd.to_str().unwrap().to_owned();
        let admit = |update: i64, text: &str| {
            let source = SourceInput {
                channel: "telegram:123".into(),
                event_id: update.to_string(),
                update_id: Some(update),
                human_id: 100,
                target_sessions: vec![session.id],
                origin: ReturnRoute {
                    chat_id: 100,
                    thread_id: 7,
                    message_id: Some(update + 1),
                },
                text: text.into(),
                telegram_files: vec![],
                telegram_album_members: vec![],
                tribu_source: None,
                transcription: None,
            };
            let raw = json!({"update_id":update,"direct_human_text":true,"message":{
                "date":0,"message_id":update + 1,"message_thread_id":7,
                "from":{"id":100,"is_bot":false,"first_name":"Human"},
                "chat":{"id":100,"type":"supergroup"},"text":text}});
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT OR IGNORE INTO bot_state(key,value) VALUES('telegram_identity',?1)",
                [json!({"id":123}).to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT OR IGNORE INTO bot_state(key,value) VALUES('stop_input_epoch:'||?1,'initial')",
                [update],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                VALUES(?1,?2,'processing',?3,?4)",
                params![update, raw.to_string(), store.instance_id, now_string()],
            )
            .unwrap();
            drop(conn);
            store
                .interaction_admit_portable_topic(
                    &source,
                    key,
                    (ForegroundEngine::Muse, &worker.transport.source, false),
                    None,
                )
                .unwrap()
                .0
        };
        let root = admit(41, "Finish the guitar round.");
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: root.text.clone(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let (local, _) = store
            .begin_routed_portable(&root, &request)
            .unwrap()
            .unwrap();
        assert!(
            store
                .expose_routed_portable(
                    &root,
                    local,
                    &owner,
                    &json!({"native_session_id":native,"adapter":"msp","workspace":workspace,
                        "native_command_id":command}),
                    false,
                    Default::default()
                )
                .unwrap()
        );
        // The human writes again while the Muse turn runs.
        let later = admit(45, "Also report the interference overlaps.");
        store
            .interaction_transport(&later.id, 100, local, Phase::Steering, None)
            .unwrap();
        assert!(
            store
                .routed_worker_steer_allowed(&root, local, &later.id, &session.cwd, false)
                .unwrap()
        );
        // Muse's accepted turn/steer answer is the native receipt.
        store
            .acknowledge_claude_steer(&root, local, &[&later.id], None, false)
            .unwrap();
        let anchor = format!("gateway:muse:{}", root.id);
        let taken = store
            .interaction_instruction(&later.id, 100)
            .unwrap()
            .unwrap();
        assert_eq!(taken.phase, Phase::Accepted);
        assert_eq!(taken.native_turn.as_deref(), Some(anchor.as_str()));
        // The root's one reply covers both originals under the same anchor.
        store
            .finish_routed_portable(
                &root,
                local,
                &json!({"phase":"completed","sessionId":native,"commandId":command,
                    "nativeTurn":command,"text":"Both handled.","steerSubmitted":[later.id]}),
                None,
                None,
            )
            .unwrap();
        let settled = store
            .interaction_instruction(&root.id, 100)
            .unwrap()
            .unwrap();
        assert_eq!(settled.phase, Phase::Accepted);
        assert_eq!(settled.native_turn.as_deref(), Some(anchor.as_str()));
    }

    #[test]
    fn muse_quota_refusal_before_work_is_continued_once_with_every_refused_original() {
        use crate::interaction::{ForegroundEngine, InteractionConfig, ReturnRoute};
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,"muse_quota_resume_topics":[7],
            "targets":[{"topic_id":7,"name":"Muse","harness":"muse"},
                       {"topic_id":9,"name":"Notes","harness":"codex"}],
            "muse_foreground":{"interaction_direct":true,"worker_command":["/fixture/muse"],
                "lean_resume_tokens":120000,
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))
        .unwrap();
        cfg.validate().unwrap();
        assert!(cfg.muse_quota_resume(7));
        assert!(
            !cfg.muse_quota_resume(1),
            "the integrating entry is never selected"
        );
        assert!(
            !cfg.muse_quota_resume(9),
            "only Muse-routed topics are selected"
        );
        assert_eq!(cfg.muse_quota_resume_candidates(), vec![7]);
        let (_, worker) = cfg.portable_route(key).unwrap();
        let owner =
            json!({"beingRef":being,"embodimentId":"embodiment:fixture","incarnationId":"current"});
        let native = "018f0000-0000-7000-8000-00000000a001";
        let workspace = session.cwd.to_str().unwrap().to_owned();
        let command = |n: u8| format!("018f0000-0000-7000-8000-0000000c00{n:02x}");
        let admit = |update: i64, text: &str| {
            let source = SourceInput {
                channel: "telegram:123".into(),
                event_id: update.to_string(),
                update_id: Some(update),
                human_id: 100,
                target_sessions: vec![session.id],
                origin: ReturnRoute {
                    chat_id: 100,
                    thread_id: 7,
                    message_id: Some(update + 1),
                },
                text: text.into(),
                telegram_files: vec![],
                telegram_album_members: vec![],
                tribu_source: None,
                transcription: None,
            };
            let raw = json!({"update_id":update,"direct_human_text":true,"message":{
                "date":0,"message_id":update + 1,"message_thread_id":7,
                "from":{"id":100,"is_bot":false,"first_name":"Human"},
                "chat":{"id":100,"type":"supergroup"},"text":text}});
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT OR IGNORE INTO bot_state(key,value) VALUES('telegram_identity',?1)",
                [json!({"id":123}).to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES('stop_input_epoch:'||?1,'initial')",
                [update],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                VALUES(?1,?2,'processing',?3,?4)",
                params![update, raw.to_string(), store.instance_id, now_string()],
            )
            .unwrap();
            drop(conn);
            let (input, _) = store
                .interaction_admit_portable_topic(
                    &source,
                    key,
                    (ForegroundEngine::Muse, &worker.transport.source, false),
                    None,
                )
                .unwrap();
            let request = TurnRequest {
                session_key: key,
                from_user_id: 100,
                prompt: text.into(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            };
            let (local, _) = store
                .begin_routed_portable(&input, &request)
                .unwrap()
                .unwrap();
            (input, local)
        };
        let reset = Utc::now().timestamp() + 3600;
        let refuse = |input: &Instruction, local: i64, n: u8| {
            assert!(
                store
                    .expose_routed_portable(
                        input,
                        local,
                        &owner,
                        &json!({"native_session_id":native,"adapter":"msp","workspace":workspace,
                            "native_command_id":command(n)}),
                        false,
                        Default::default()
                    )
                    .unwrap()
            );
            store
                .finish_routed_portable(
                    input,
                    local,
                    &json!({"phase":"subscription_limited","reason":"quota_exhausted",
                        "sessionId":native,"commandId":command(n),"nativeTurn":command(n),
                        "limit":{"window":"provider_tier","resets_at":reset},
                        "terminalObserved":true,"workObserved":false,"quotaResumeBound":true,
                        "steerSubmitted":[],"gatewayQuotaRecoveryProfile":"muse:fixture"}),
                    None,
                    None,
                )
                .unwrap();
        };
        let (first, first_turn) = admit(41, "Finish the guitar round.");
        refuse(&first, first_turn, 1);
        let (second, second_turn) = admit(45, "Also report the interference overlaps.");
        refuse(&second, second_turn, 2);
        for input in [&first, &second] {
            let (phase, profile, limit): (String, Option<String>, Option<i64>) = store
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT phase,json_extract(doc,'$.quota_recovery.profile'),
                        json_extract(doc,'$.subscription_limit.resets_at')
                     FROM interaction_instructions WHERE id=?1",
                    [&input.id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .unwrap();
            // A refusal before work is a definite rejection, not an uncertain effect.
            assert_eq!(
                (phase.as_str(), profile.as_deref(), limit),
                ("rejected", Some("muse:fixture"), Some(reset))
            );
        }
        // Nothing is due before the reset.
        assert!(
            store
                .due_portable_quota(key, 100, "muse:fixture", Harness::Muse)
                .unwrap()
                .is_none()
        );
        let passed = Utc::now().timestamp() - 60;
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.subscription_limit.resets_at',?1)
                 WHERE session_id=?2",
                params![passed, session.id],
            )
            .unwrap();
        assert!(
            store
                .due_portable_quota(key, 100, "another-profile", Harness::Muse)
                .unwrap()
                .is_none()
        );
        let (due, due_reset, _, pinned) = store
            .due_portable_quota(key, 100, "muse:fixture", Harness::Muse)
            .unwrap()
            .unwrap();
        assert_eq!(
            (due.as_str(), due_reset, pinned.as_str()),
            (second.id.as_str(), passed, native)
        );
        // The next observation waits five minutes.
        assert!(
            store
                .due_portable_quota(key, 100, "muse:fixture", Harness::Muse)
                .unwrap()
                .is_none()
        );
        let next = store
            .claim_portable_quota(
                &cfg,
                key,
                &due,
                "muse:fixture",
                passed,
                ForegroundEngine::Muse,
            )
            .unwrap()
            .unwrap();
        assert!(
            next.text
                .contains("The Muse subscription quota reset has been verified.")
        );
        assert!(
            next.text.contains("[1] Finish the guitar round."),
            "{}",
            next.text
        );
        assert!(
            next.text
                .contains("[2] Also report the interference overlaps.")
        );
        let author = store.interaction_author(&next.id, 100).unwrap().unwrap();
        assert_eq!(author["kind"], "quota_recovery");
        assert_eq!(author["original_instruction"], second.id.as_str());
        assert_eq!(author["carried_instructions"], json!([first.id]));
        for input in [&first, &second] {
            let claim: Option<String> = store
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT json_extract(doc,'$.quota_recovery.claim') FROM interaction_instructions WHERE id=?1",
                    [&input.id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(claim.as_deref(), Some(next.id.as_str()));
        }
        // One continuation per quota event.
        assert!(
            store
                .claim_portable_quota(
                    &cfg,
                    key,
                    &due,
                    "muse:fixture",
                    passed,
                    ForegroundEngine::Muse
                )
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .due_portable_quota(key, 100, "muse:fixture", Harness::Muse)
                .unwrap()
                .is_none()
        );
        assert!(
            super::super::session_requests::session_input_allowed_on(
                &store.conn.lock().unwrap(),
                &next.id,
                100
            )
            .unwrap()
        );

        // The continuation's lean start leaves the retained session as history.
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: next.text.clone(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let (local, _) = store
            .begin_routed_portable(&next, &request)
            .unwrap()
            .unwrap();
        let fresh = "018f0000-0000-7000-8000-00000000b002";
        let lean = |previous: &str| {
            json!({"native_session_id":fresh,"adapter":"msp","workspace":workspace,
                "native_command_id":command(3),
                "lean_resume":{"previous_native_session":previous,"context_tokens":200044,
                    "threshold_tokens":120000,"seed_sha256":"a".repeat(64)}})
        };
        let receipts = || -> i64 {
            store
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM audit_log WHERE action='muse_lean_resume'",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        };
        let unexposed = |prepared: &Value| {
            store
                .expose_routed_portable(&next, local, &owner, prepared, false, Default::default())
                .unwrap()
        };
        assert!(!unexposed(&lean("0a767c53-7740-4b98-8bab-f00b473602bb")));
        let mut silent = lean(native);
        silent.as_object_mut().unwrap().remove("lean_resume");
        assert!(
            !unexposed(&silent),
            "another session needs the lean receipt"
        );
        assert_eq!(receipts(), 0);
        assert!(unexposed(&lean(native)));
        assert_eq!(receipts(), 1);
        let thread: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT native_thread_id FROM turns WHERE id=?1",
                [local],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(thread, fresh);
        let conn = store.conn.lock().unwrap();
        let exposed = super::super::interaction::instruction_on(&conn, &next.id, 100)
            .unwrap()
            .unwrap();
        assert!(quota_continuation_allowed_on(&conn, &exposed, &author).unwrap());
    }

    #[test]
    fn verified_claude_quota_claim_starts_one_attributed_continuation() {
        check_claude_quota_claim(false, false);
    }

    #[test]
    fn historical_quota_arm_requires_the_exact_interruption_and_canonical_return() {
        check_claude_quota_claim(true, false);
    }

    #[test]
    fn failover_capacity_claims_one_continuation_before_the_reset() {
        check_claude_quota_claim(false, true);
    }

    fn check_claude_quota_claim(explicit: bool, failover: bool) {
        use crate::interaction::{ForegroundEngine, InteractionConfig, ReturnRoute};
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "claude_quota_resume_topics":if failover { json!("all") } else { json!([7]) },
            "targets":[{"topic_id":7,"name":"Design","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))
        .unwrap();
        cfg.validate().unwrap();
        let (_, worker) = cfg.portable_route(key).unwrap();
        let source = SourceInput {
            channel: "telegram:123".into(),
            event_id: "41".into(),
            update_id: Some(41),
            human_id: 100,
            target_sessions: vec![session.id],
            origin: ReturnRoute {
                chat_id: 100,
                thread_id: 7,
                message_id: Some(42),
            },
            text: "Finish the retained design.".into(),
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
        };
        let raw = json!({"update_id":41,"direct_human_text":true,"message":{
            "date":0,"message_id":42,"message_thread_id":7,"from":{"id":100,"is_bot":false,"first_name":"Human"},
            "chat":{"id":100,"type":"supergroup"},"text":source.text}});
        let conn = store.conn.lock().unwrap();
        conn.execute("INSERT INTO bot_state(key,value) VALUES('telegram_identity',?1),('stop_input_epoch:41','initial')",
            [json!({"id":123}).to_string()]).unwrap();
        conn.execute(
            "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
            VALUES(41,?1,'processing',?2,?3)",
            params![raw.to_string(), store.instance_id, now_string()],
        )
        .unwrap();
        drop(conn);
        let (input, _) = store
            .interaction_admit_portable_topic(
                &source,
                key,
                (ForegroundEngine::Claude, &worker.transport.source, false),
                None,
            )
            .unwrap();
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: source.text.clone(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let (local, paired) = store
            .begin_routed_portable(&input, &request)
            .unwrap()
            .unwrap();
        assert!(paired);
        let owner =
            json!({"beingRef":being,"embodimentId":"embodiment:fixture","incarnationId":"current"});
        let native = "2490f942-7224-4221-8985-1219a0ae42f8";
        let completed_native = "c84c2149-864e-4d53-9263-fd2be3dad219";
        let scoped_return = Uuid::new_v4().to_string();
        assert!(
            store
                .expose_routed_portable(
                    &input,
                    local,
                    &owner,
                    &json!({"native_session_id":native,"native_session_scope":"a".repeat(64)}),
                    false,
                    Default::default()
                )
                .unwrap()
        );
        let observed_reset = Utc::now().timestamp() + 600;
        store.finish_routed_portable(&input, local, &json!({
            "phase":"subscription_limited","limit":{"window":"seven_day","resets_at":observed_reset},
            "terminalObserved":true,"workObserved":false,"quotaResumeBound":true,
            "steerSubmitted":[],"gatewayQuotaRecoveryProfile":"selected-profile","sessionId":native,
        }),None,None).unwrap();
        if explicit {
            let pinned = local - 2;
            let interrupted = local - 1;
            let mut authorization = raw.clone();
            authorization["update_id"] = json!(43);
            authorization["message"]["message_thread_id"] = json!(8);
            authorization["message"]["text"] =
                json!("Read retained results in the exact interrupted session.");
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                 VALUES(43,?1,'settled',?2,?3)",
                params![authorization.to_string(), store.instance_id, now_string()],
            )
            .unwrap();
            for (id, phase) in [(pinned, "completed"), (interrupted, "failed")] {
                conn.execute(
                    "INSERT INTO turns(id,session_id,from_user_id,prompt,status,started_at,
                     execution_harness,execution_generation,execution_native_scope,execution_body,native_thread_id)
                     SELECT ?1,session_id,from_user_id,'past turn',?2,started_at,
                     execution_harness,execution_generation,execution_native_scope,execution_body,?3
                     FROM turns WHERE id=?4",
                    params![id,phase,completed_native,local],
                ).unwrap();
            }
            conn.execute(
                "INSERT INTO interaction_sources(id,human_id,channel,event_id,origin_chat,origin_thread,origin_message,doc,created_at)
                 SELECT 'interrupted-source',human_id,channel,'interrupted',origin_chat,origin_thread,origin_message,doc,created_at
                 FROM interaction_sources WHERE id=?1",
                [&input.input_id],
            ).unwrap();
            conn.execute(
                "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,instance_id,doc)
                 SELECT 'interrupted','interrupted-source',session_id,sequence-1,'uncertain',instance_id,
                   json_set(doc,'$.local_turn',?1,'$.native_input_accepted',json('true'))
                 FROM interaction_instructions WHERE id=?2",
                params![interrupted,input.id],
            ).unwrap();
            conn.execute(
                "UPDATE interaction_instructions SET doc=json_remove(doc,'$.quota_recovery.profile') WHERE id=?1",
                [&input.id],
            ).unwrap();
            drop(conn);
            let returns = [scoped_return.clone()];
            let mut arm = ClaudeQuotaArm {
                instruction: &input.id,
                authorization: 43,
                pinned_turn: local,
                returns: &returns,
            };
            assert!(store.claude_quota_arm_candidate(&cfg, &arm).is_err());
            arm.pinned_turn = pinned;
            let refusal = store
                .claude_quota_arm(&cfg, &arm, "selected-profile", observed_reset)
                .unwrap_err();
            assert!(
                refusal.to_string().contains("selected canonical return"),
                "{refusal}"
            );
            assert!(
                store
                    .due_claude_quota_original(key, 100, "selected-profile")
                    .unwrap()
                    .is_none()
            );
            let renewal = Utc::now().timestamp() - 1;
            let mut fresh = raw.clone();
            fresh["message"]["message_thread_id"] = json!(1);
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                 VALUES(44,?1,'handled',?2,?3)",
                params![fresh.to_string(), store.instance_id, now_string()],
            )
            .unwrap();
            conn.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.quota_recovery.arm',json(?2))
                 WHERE id=?1",
                params![input.id, json!({"type":"explicit_quota_arm_v1","authorization_update":43,
                    "pinned_turn":pinned,"reset":renewal,"profile":"legacy"}).to_string()],
            )
            .unwrap();
            drop(conn);
            assert!(store.authorized_claude_arm(&input.id, 100, 43).is_err());
            assert!(store.authorized_claude_arm(&input.id, 101, 44).is_err());
            assert_eq!(
                store.authorized_claude_arm(&input.id, 100, 44).unwrap(),
                (key, "seven_day".into(), renewal, None),
            );
            // Revalidation never bypasses the frozen reset or admits a missing return.
            assert!(
                store
                    .claim_claude_quota_with_authorization(
                        &cfg,
                        key,
                        &input.id,
                        "new-profile",
                        renewal,
                        Some(44),
                    )
                    .unwrap()
                    .is_none()
            );
            return;
        }
        assert!(
            store
                .due_claude_quota_original(key, 100, "selected-profile")
                .unwrap()
                .is_none()
        );
        if failover {
            // Before the reset, only the failover probe sees the cut, once per
            // five minutes, with the pinned session.
            assert!(
                store
                    .due_claude_quota_failover(key, 100, "another-profile")
                    .unwrap()
                    .is_none()
            );
            let due = store
                .due_claude_quota_failover(key, 100, "selected-profile")
                .unwrap()
                .unwrap();
            assert_eq!(
                (due.0.as_str(), due.2, due.4.as_str()),
                (input.id.as_str(), observed_reset, native)
            );
            assert!(
                store
                    .due_claude_quota_failover(key, 100, "selected-profile")
                    .unwrap()
                    .is_none()
            );
            // A later probe still runs after many earlier ones found no room.
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE interaction_instructions SET doc=json_set(doc,
                     '$.quota_recovery.failover_probes',40,'$.quota_recovery.last_probe',?2) WHERE id=?1",
                    params![input.id, Utc::now().timestamp() - 301],
                )
                .unwrap();
            assert!(
                store
                    .due_claude_quota_failover(key, 100, "selected-profile")
                    .unwrap()
                    .is_some()
            );
            // The ordinary reset claim still refuses a future reset.
            assert!(
                store
                    .claim_claude_quota_original(
                        &cfg,
                        key,
                        &input.id,
                        "selected-profile",
                        observed_reset
                    )
                    .unwrap()
                    .is_none()
            );
            let next = store
                .claim_claude_quota_failover(
                    &cfg,
                    key,
                    &input.id,
                    "selected-profile",
                    observed_reset,
                )
                .unwrap()
                .unwrap();
            assert_ne!(next.id, input.id);
            assert!(
                next.text
                    .starts_with("Capacity on another Claude subscription slot")
            );
            let author = store.interaction_author(&next.id, 100).unwrap().unwrap();
            assert_eq!(author["kind"], "quota_recovery");
            assert_eq!(author["pinned_native_session"], native);
            assert!(
                store
                    .interaction_session_input_allowed(&next.id, 100)
                    .unwrap()
            );
            let recorded: bool = store
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT json_extract(doc,'$.quota_recovery.failover') FROM interaction_instructions WHERE id=?1",
                    [&input.id],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(recorded);
            // One continuation per quota event, on either path.
            assert!(
                store
                    .claim_claude_quota_failover(
                        &cfg,
                        key,
                        &input.id,
                        "selected-profile",
                        observed_reset
                    )
                    .unwrap()
                    .is_none()
            );
            return;
        }
        let reset = Utc::now().timestamp() - 1;
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,
            '$.subscription_limit.resets_at',?2) WHERE id=?1",
                params![input.id, reset],
            )
            .unwrap();
        assert!(
            store
                .claim_claude_quota_original(&cfg, key, &input.id, "selected-profile", reset)
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .due_claude_quota_original(key, 100, "another-profile")
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .due_claude_quota_original(key, 100, "selected-profile")
                .unwrap()
                .unwrap()
                .0,
            input.id
        );
        let next = store
            .claim_claude_quota_original(&cfg, key, &input.id, "selected-profile", reset)
            .unwrap()
            .unwrap();
        assert_ne!(next.id, input.id);
        assert_eq!(next.requests, input.requests);
        let author = store.interaction_author(&next.id, 100).unwrap().unwrap();
        assert_eq!(author["kind"], "quota_recovery");
        assert_eq!(author["pinned_native_session"], native);
        assert!(
            store
                .interaction_session_input_allowed(&next.id, 100)
                .unwrap()
        );
        assert!(
            store
                .claim_claude_quota_original(&cfg, key, &input.id, "selected-profile", reset)
                .unwrap()
                .is_none()
        );
        let mut newer = raw.clone();
        newer["update_id"] = json!(44);
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
            VALUES(44,?1,'received',?2,?3)",
                params![newer.to_string(), store.instance_id, now_string()],
            )
            .unwrap();
        assert!(
            !store
                .interaction_session_input_allowed(&next.id, 100)
                .unwrap()
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM incoming_updates WHERE update_id=44", [])
            .unwrap();
        let continuation = TurnRequest {
            prompt: next.text.clone(),
            ..request
        };
        let (local, paired) = store
            .begin_routed_portable(&next, &continuation)
            .unwrap()
            .unwrap();
        assert!(paired);
        assert!(
            store
                .expose_routed_portable(
                    &next,
                    local,
                    &owner,
                    &json!({"native_session_id":native,"native_session_scope":"a".repeat(64)}),
                    false,
                    Default::default()
                )
                .unwrap()
        );
        let requests = |human, session: &str, parent: &str| {
            store.routed_portable_session_requests(key, human, session, parent, local, None)
        };
        assert!(requests(100, native, &next.id).unwrap().is_empty());
        assert!(requests(101, native, &next.id).is_err());
        assert!(requests(100, "another-claude-session", &next.id).is_err());
        assert!(requests(100, native, &input.id).is_err());
        let bind_claim = |claim: &str| {
            store.conn.lock().unwrap().execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.quota_recovery.claim',?2)
                 WHERE id=?1",
                params![input.id, claim],
            ).unwrap();
        };
        bind_claim("superseded-claim");
        assert!(requests(100, native, &next.id).is_err());
        bind_claim(&next.id);
        assert!(
            !store
                .interaction_session_parent_eligible(&next.id, 100)
                .unwrap()
        );

        let replies=store.finish_routed_portable(&next,local,&json!({
            "phase":"completed","sessionId":native,"text":"The requested work continued in the original topic."
        }),None,None).unwrap();
        assert!(requests(100, native, &next.id).is_err());
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].origin, source.origin);
        assert_eq!(replies[0].internal, Some(false));
    }

    #[test]
    fn direct_claude_quota_notice_uses_one_owned_publication_per_reset_window() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let local = store
            .record_turn_started(
                session.id,
                &TurnRequest {
                    session_key: key,
                    from_user_id: 100,
                    prompt: "Review this draft.".into(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap();
        let reset = Utc::now().timestamp() + 600;
        let limit = crate::interaction::SubscriptionLimit {
            window: Some("seven_day".into()),
            resets_at: Some(reset),
        };
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "UPDATE turns SET status='failed',execution_harness='claude',
                execution_generation=(SELECT generation FROM conversation_entry_generations WHERE session_id=?2)
              WHERE id=?1", params![local, session.id],
        ).unwrap();
        conn.execute(
            "INSERT INTO interaction_sources VALUES('quota',100,42,'telegram:123','42',100,7,52,'{}',?1)",
            [now_string()],
        ).unwrap();
        conn.execute(
            "INSERT INTO interaction_instructions VALUES('quota','quota',?1,1,'rejected',?2,?3)",
            params![
                session.id,
                json!({"local_turn":local,"subscription_limit":limit}).to_string(),
                store.instance_id
            ],
        )
        .unwrap();
        for _ in 0..2 {
            super::super::topic_publications::claude_quota_notice_on(&conn, "quota", local, &limit)
                .unwrap();
        }
        drop(conn);
        assert!(store.topic_publication_claim(key, 101).unwrap().is_none());
        let notice = store.topic_publication_claim(key, 100).unwrap().unwrap();
        assert!(notice.direct);
        assert_eq!(notice.kind, "claude_quota_notice");
        assert_eq!(notice.source, format!("seven_day:{reset}"));
        store
            .topic_publication_parts(notice.id, &[notice.body])
            .unwrap();
        assert!(store.topic_publication_reserve(notice.id, 0).unwrap());
        store
            .topic_publication_receipt(notice.id, 0, None, true)
            .unwrap();
        store.topic_publication_finish(notice.id).unwrap();
        assert!(store.topic_publication_claim(key, 100).unwrap().is_none());
    }

    #[test]
    fn antigravity_quota_refusal_is_retained_uncertain_with_its_limit() {
        // agy refused the submitted original for its model quota. Gateway
        // records it as quota-limited and uncertain (never replayed); a
        // refusal that denies work is not a qualified agy outcome.
        use crate::interaction::{ForegroundEngine, InteractionConfig, ReturnRoute};
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":7,"name":"Design","harness":"antigravity"},
                       {"topic_id":8,"name":"Notes","harness":"antigravity"},
                       {"topic_id":9,"name":"Plans","harness":"antigravity"}],
            "antigravity_foreground":{"interaction_direct":true,"agy_cli":true,
                "worker_command":["/fixture/agy"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))
        .unwrap();
        cfg.validate().unwrap();
        let (_, worker) = cfg.portable_route(SessionKey::new(100, Some(7))).unwrap();
        let owner =
            json!({"beingRef":being,"embodimentId":"embodiment:fixture","incarnationId":"current"});
        let admit = |update: i64, thread: i64, text: &str| {
            let key = SessionKey::new(100, Some(thread));
            let session = store.ensure_session(key, 100, &defaults).unwrap();
            let source = SourceInput {
                channel: "telegram:123".into(),
                event_id: update.to_string(),
                update_id: Some(update),
                human_id: 100,
                target_sessions: vec![session.id],
                origin: ReturnRoute {
                    chat_id: 100,
                    thread_id: thread,
                    message_id: Some(update + 1),
                },
                text: text.into(),
                telegram_files: vec![],
                telegram_album_members: vec![],
                tribu_source: None,
                transcription: None,
            };
            let raw = json!({"update_id":update,"direct_human_text":true,"message":{
                "date":0,"message_id":update + 1,"message_thread_id":thread,
                "from":{"id":100,"is_bot":false,"first_name":"Human"},
                "chat":{"id":100,"type":"supergroup"},"text":text}});
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT OR IGNORE INTO bot_state(key,value) VALUES('telegram_identity',?1)",
                [json!({"id":123}).to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES('stop_input_epoch:'||?1,'initial')",
                [update],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                VALUES(?1,?2,'processing',?3,?4)",
                params![update, raw.to_string(), store.instance_id, now_string()],
            )
            .unwrap();
            drop(conn);
            let (input, _) = store
                .interaction_admit_portable_topic(
                    &source,
                    key,
                    (
                        ForegroundEngine::Antigravity,
                        &worker.transport.source,
                        false,
                    ),
                    None,
                )
                .unwrap();
            let request = TurnRequest {
                session_key: key,
                from_user_id: 100,
                prompt: text.into(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            };
            let (local, _) = store
                .begin_routed_portable(&input, &request)
                .unwrap()
                .unwrap();
            (input, local)
        };
        for (update, thread, native, work, retained) in [
            (
                41,
                7,
                "0a767c53-7740-4b98-8bab-f00b473602bb",
                json!(null),
                true,
            ),
            (
                45,
                8,
                "1b878d64-8851-4c09-9cbc-0a1c584713cc",
                json!(true),
                true,
            ),
            (
                49,
                9,
                "2c989e75-9962-4d1a-adcd-1b2d695824dd",
                json!(false),
                false,
            ),
        ] {
            let (input, local) = admit(update, thread, "Keep building the itinerary.");
            assert!(
                store
                    .expose_routed_portable(
                        &input,
                        local,
                        &owner,
                        &json!({"native_session_id":native}),
                        false,
                        Default::default()
                    )
                    .unwrap(),
                "{update}"
            );
            let mut outcome = json!({"phase":"subscription_limited","sessionId":native,
                "terminalObserved":true,"limit":{"window":"provider_tier"}});
            if !work.is_null() {
                outcome["workObserved"] = work;
            }
            store
                .finish_routed_portable(&input, local, &outcome, None, None)
                .unwrap();
            let settled = store
                .interaction_instruction(&input.id, 100)
                .unwrap()
                .unwrap();
            assert_eq!(
                settled.phase,
                Phase::Uncertain,
                "an agy quota refusal is never replayed"
            );
            assert_eq!(
                settled
                    .subscription_limit
                    .map(|limit| (limit.window, limit.resets_at)),
                retained.then(|| (Some("provider_tier".to_owned()), None)),
                "{outcome}"
            );
        }
    }

    /// One Antigravity topic (7) of the paired human 100 with agy quota
    /// continuation selected: the admission, turn and quota steps the
    /// batching tests share.
    struct Agy {
        _file: tempfile::NamedTempFile,
        store: Store,
        cfg: crate::interaction::InteractionConfig,
        key: SessionKey,
        session: i64,
        owner: Value,
    }

    const AGY_NATIVE: &str = "4e1b9f97-1b84-4f1c-8c62-3f8b7d2d1b22";

    impl Agy {
        fn new() -> Self {
            let file = tempfile::NamedTempFile::new().unwrap();
            let defaults = super::super::tests::defaults();
            let store = Store::open(file.path(), &[100], &defaults).unwrap();
            let being = format!("dm:being:v1:{}", "A".repeat(43));
            let cfg: crate::interaction::InteractionConfig = serde_json::from_value(json!({
                "human_id":100,"chat_id":100,"topic_id":1,"antigravity_quota_resume_topics":[7],
                "targets":[{"topic_id":7,"name":"Antigravity","harness":"antigravity"}],
                "antigravity_foreground":{"interaction_direct":true,"agy_cli":true,
                    "worker_command":["/fixture/agy"],
                    "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                        "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
            }))
            .unwrap();
            cfg.validate().unwrap();
            let key = SessionKey::new(100, Some(7));
            let session = store.ensure_session(key, 100, &defaults).unwrap().id;
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "INSERT OR IGNORE INTO bot_state(key,value) VALUES('telegram_identity',?1)",
                    [json!({"id":123}).to_string()],
                )
                .unwrap();
            let owner = json!({"beingRef":being,"embodimentId":"embodiment:fixture",
                "incarnationId":"current"});
            Self {
                _file: file,
                store,
                cfg,
                key,
                session,
                owner,
            }
        }

        /// A direct Telegram text of the human, admitted and queued.
        fn admit(&self, update: i64, text: &str) -> Instruction {
            let source = SourceInput {
                channel: "telegram:123".into(),
                event_id: update.to_string(),
                update_id: Some(update),
                human_id: 100,
                target_sessions: vec![self.session],
                origin: crate::interaction::ReturnRoute {
                    chat_id: 100,
                    thread_id: 7,
                    message_id: Some(update + 1),
                },
                text: text.into(),
                telegram_files: vec![],
                telegram_album_members: vec![],
                tribu_source: None,
                transcription: None,
            };
            let raw = json!({"update_id":update,"direct_human_text":true,"message":{
                "date":0,"message_id":update + 1,"message_thread_id":7,
                "from":{"id":100,"is_bot":false,"first_name":"Human"},
                "chat":{"id":100,"type":"supergroup"},"text":text}});
            {
                let conn = self.store.conn.lock().unwrap();
                conn.execute(
                    "INSERT INTO bot_state(key,value) VALUES('stop_input_epoch:'||?1,'initial')",
                    [update],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                    VALUES(?1,?2,'processing',?3,?4)",
                    params![update, raw.to_string(), self.store.instance_id, now_string()],
                )
                .unwrap();
            }
            let (_, worker) = self.cfg.portable_route(self.key).unwrap();
            self.store
                .interaction_admit_portable_topic(
                    &source,
                    self.key,
                    (
                        crate::interaction::ForegroundEngine::Antigravity,
                        &worker.transport.source,
                        true,
                    ),
                    None,
                )
                .unwrap()
                .0
        }

        fn begin(&self, root: &Instruction) -> i64 {
            let request = TurnRequest {
                session_key: self.key,
                from_user_id: 100,
                prompt: root.text.clone(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            };
            self.store
                .begin_routed_portable(root, &request)
                .unwrap()
                .unwrap()
                .0
        }

        fn expose(&self, root: &Instruction, local: i64) -> bool {
            self.store
                .expose_routed_portable(
                    root,
                    local,
                    &self.owner,
                    &json!({"native_session_id":AGY_NATIVE}),
                    false,
                    Default::default(),
                )
                .unwrap()
        }

        fn finish(&self, root: &Instruction, local: i64, outcome: Value) {
            self.store
                .finish_routed_portable(root, local, &outcome, None, None)
                .unwrap();
        }

        fn answer(&self, root: &Instruction, local: i64) {
            self.finish(
                root,
                local,
                json!({"phase":"completed","sessionId":AGY_NATIVE,"text":"Answer.",
                    "terminalObserved":true,"workObserved":true}),
            );
        }

        /// agy refuses the submitted prompt for its quota before any work.
        fn refuse(&self, root: &Instruction, local: i64) {
            self.finish(
                root,
                local,
                json!({"phase":"subscription_limited","sessionId":AGY_NATIVE,
                    "terminalObserved":true,"workObserved":false,"quotaResumeBound":true,
                    "steerSubmitted":[],"gatewayQuotaRecoveryProfile":"agy:fixture",
                    "limit":{"window":"provider_tier","resets_at":Utc::now().timestamp() + 3600}}),
            );
        }

        fn read(&self, i: &Instruction) -> Instruction {
            self.store
                .interaction_instruction(&i.id, 100)
                .unwrap()
                .unwrap()
        }

        fn set(&self, i: &Instruction, path: &str, value: i64) {
            self.store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE interaction_instructions SET doc=json_set(doc,?2,?3) WHERE id=?1",
                    params![i.id, path, value],
                )
                .unwrap();
        }

        fn pass_reset(&self, refused: &Instruction) {
            self.set(
                refused,
                "$.subscription_limit.resets_at",
                Utc::now().timestamp() - 60,
            );
        }

        /// The refusal whose capacity check is due, after counting the check.
        fn due(&self) -> Option<String> {
            self.store
                .due_portable_quota(self.key, 100, "agy:fixture", Harness::Antigravity)
                .unwrap()
                .map(|due| due.0)
        }

        /// The capacity check found room: claim the one continuation.
        fn claim(&self, refused: &Instruction) -> Option<Instruction> {
            let reset: i64 = self
                .store
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT json_extract(doc,'$.subscription_limit.resets_at')
                     FROM interaction_instructions WHERE id=?1",
                    [&refused.id],
                    |row| row.get(0),
                )
                .unwrap();
            self.store
                .claim_portable_quota(
                    &self.cfg,
                    self.key,
                    &refused.id,
                    "agy:fixture",
                    reset,
                    crate::interaction::ForegroundEngine::Antigravity,
                )
                .unwrap()
        }

        fn batch(&self, root: &Instruction, local: i64) -> Vec<String> {
            ids(&self.store.routed_portable_batch(root, local).unwrap())
        }

        fn held(&self, i: &Instruction) -> bool {
            self.store.interaction_quota_held(&i.id).unwrap()
        }

        fn queued(&self) -> Vec<String> {
            self.store.agy_queued_originals(self.session, 100).unwrap()
        }

        fn stalled(&self) -> Vec<String> {
            self.store
                .interaction_stalled_queued(-1)
                .unwrap()
                .into_iter()
                .map(|(id, _)| id)
                .collect()
        }

        /// The first message refused with `joined` in its prompt.
        fn refused_batch(&self, joined: &[(i64, &str)]) -> (Instruction, Vec<Instruction>) {
            let first = self.admit(81, "First message.");
            let joined: Vec<_> = joined.iter().map(|(u, t)| self.admit(*u, t)).collect();
            let local = self.begin(&first);
            assert_eq!(self.batch(&first, local), ids(&joined));
            assert!(self.expose(&first, local));
            self.refuse(&first, local);
            assert_eq!(self.read(&first).phase, Phase::Rejected);
            (first, joined)
        }
    }

    fn ids<'a>(list: impl IntoIterator<Item = &'a Instruction>) -> Vec<String> {
        list.into_iter().map(|i| i.id.clone()).collect()
    }

    #[test]
    fn antigravity_messages_queued_behind_a_turn_join_the_next_turn_together() {
        // 2026-12-19, #Antigravity: messages the human sent while an agy turn
        // ran were answered one turn each. Antigravity cannot be steered, so
        // the ones queued behind a turn join the next turn's prompt together,
        // in order, and each settles with that turn.
        let agy = Agy::new();
        let first = agy.admit(61, "First message.");
        let local = agy.begin(&first);
        let second = agy.admit(63, "Second message.");
        let third = agy.admit(65, "Third message.");
        let fourth = agy.admit(67, "/new");
        assert!(agy.expose(&first, local));
        agy.answer(&first, local);
        // The next turn takes the second message and the third one with it,
        // in order; a command still keeps a turn of its own.
        let next = agy.begin(&second);
        assert_eq!(agy.batch(&second, next), ids([&third]));
        assert!(agy.expose(&second, next));
        agy.answer(&second, next);
        let (second, third, fourth) = (agy.read(&second), agy.read(&third), agy.read(&fourth));
        assert_eq!(second.phase, Phase::Accepted);
        assert_eq!(
            third.phase,
            Phase::Accepted,
            "the third message joined the turn"
        );
        assert_eq!(third.local_turn, Some(next));
        assert_eq!(third.native_turn, second.native_turn);
        assert_eq!(fourth.phase, Phase::Queued);
        assert_eq!(fourth.local_turn, None);
        assert_eq!(
            ids(&agy.store.interaction_turn_inputs(next, 100).unwrap()),
            ids([&second, &third])
        );
    }

    #[test]
    fn antigravity_refusal_before_work_returns_joined_messages_to_the_queue_for_the_continuation() {
        // A quota refusal before any work of a turn that several messages
        // joined rejects only the root (which the continuation carries). The
        // joined messages return to the queue in order, unbound, wait for the
        // reset without being refused one by one, and join the continuation.
        let agy = Agy::new();
        let (first, joined) = agy.refused_batch(&[(83, "Second message."), (85, "Third message.")]);
        for (joined, text) in joined.iter().zip(["Second message.", "Third message."]) {
            let joined = agy.read(joined);
            assert_eq!(
                joined.phase,
                Phase::Queued,
                "a joined message is never rejected with its root"
            );
            assert_eq!(
                (
                    joined.local_turn,
                    joined.native_turn.as_deref(),
                    joined.text.as_str()
                ),
                (None, None, text)
            );
            assert!(!joined.native_input_accepted);
            assert!(agy.held(&joined));
        }
        assert_eq!(agy.queued(), ids(&joined));
        assert!(agy.stalled().is_empty(), "held is not stalled");
        agy.pass_reset(&first);
        assert_eq!(agy.due(), Some(first.id.clone()));
        let next = agy.claim(&first).unwrap();
        let continued = agy.begin(&next);
        assert_eq!(agy.batch(&next, continued), ids(&joined));
        assert!(agy.expose(&next, continued));
        agy.answer(&next, continued);
        for joined in &joined {
            let joined = agy.read(joined);
            assert_eq!(joined.phase, Phase::Accepted);
            assert_eq!(joined.local_turn, Some(continued));
        }
        assert_eq!(agy.read(&first).phase, Phase::Rejected);
        assert!(agy.due().is_none() && agy.claim(&first).is_none());
        assert!(agy.queued().is_empty());
    }

    /// The refused original runs once, in its one continuation; the joined
    /// prefix is accepted once with it; the unbound tail stays queued in
    /// order, released for the topic's next turn.
    fn assert_continued_once(
        agy: &Agy,
        first: &Instruction,
        next: &Instruction,
        continued: i64,
        prefix: &[Instruction],
        tail: &[Instruction],
    ) {
        assert_eq!(agy.read(first).phase, Phase::Rejected);
        assert_eq!(agy.read(next).phase, Phase::Accepted);
        assert!(agy.due().is_none() && agy.claim(first).is_none());
        for joined in prefix {
            let joined = agy.read(joined);
            assert_eq!(
                (joined.phase, joined.local_turn),
                (Phase::Accepted, Some(continued))
            );
        }
        assert_eq!(agy.queued(), ids(tail));
        for queued in tail {
            assert_eq!(agy.read(queued).local_turn, None);
            assert!(!agy.held(queued), "released once the continuation settled");
        }
    }

    #[test]
    fn antigravity_quota_tail_past_the_budget_never_cancels_its_continuation() {
        // Review of #1772 round 1: texts admitted while a quota refusal waits
        // for its reset, beyond what fits the continuation's prompt, and one
        // admitted between its preparation and exposure, must not cancel it.
        let agy = Agy::new();
        let (first, mut joined) =
            agy.refused_batch(&[(83, "Second message."), (85, "Third message.")]);
        let long = "x".repeat(3500);
        for update in [87, 89, 91, 93] {
            let text = agy.admit(update, &long);
            assert!(agy.held(&text));
            joined.push(text);
        }
        agy.pass_reset(&first);
        assert_eq!(agy.due(), Some(first.id.clone()));
        let next = agy
            .claim(&first)
            .expect("the waiting texts are not new direction");
        let continued = agy.begin(&next);
        let tail = joined.split_off(5);
        assert_eq!(
            agy.batch(&next, continued),
            ids(&joined),
            "the 12 KiB bound holds"
        );
        let late = agy.admit(95, "Written while the continuation is prepared.");
        assert!(agy.held(&late) && agy.held(&tail[0]));
        assert!(
            agy.expose(&next, continued),
            "the tail never cancels its continuation"
        );
        agy.answer(&next, continued);
        let tail = [tail, vec![late]].concat();
        assert_continued_once(&agy, &first, &next, continued, &joined, &tail);
        // The released tail is the topic's next turn, together and in order.
        assert_eq!(agy.stalled(), ids([&tail[0]]));
        let after = agy.begin(&tail[0]);
        assert_eq!(agy.batch(&tail[0], after), ids([&tail[1]]));
    }

    #[test]
    fn antigravity_quota_command_boundary_never_cancels_its_continuation() {
        let agy = Agy::new();
        let (first, joined) = agy.refused_batch(&[(83, "Second message."), (85, "Third message.")]);
        let tail = [agy.admit(87, "/new"), agy.admit(89, "After the command.")];
        agy.pass_reset(&first);
        assert_eq!(agy.due(), Some(first.id.clone()));
        let next = agy
            .claim(&first)
            .expect("a waiting command is not new direction");
        let continued = agy.begin(&next);
        assert_eq!(
            agy.batch(&next, continued),
            ids(&joined),
            "the command ends the batch"
        );
        assert!(agy.expose(&next, continued));
        agy.answer(&next, continued);
        assert_continued_once(&agy, &first, &next, continued, &joined, &tail);
    }

    #[test]
    fn antigravity_final_quota_check_with_capacity_claims_its_continuation() {
        let agy = Agy::new();
        let (first, joined) = agy.refused_batch(&[(83, "Second message.")]);
        agy.set(&first, "$.quota_recovery.probes", 23);
        agy.pass_reset(&first);
        assert_eq!(agy.due(), Some(first.id.clone()), "the 24th check");
        assert!(agy.held(&joined[0]), "the last check may still finish");
        let next = agy
            .claim(&first)
            .expect("the last check finishes with its continuation");
        let continued = agy.begin(&next);
        assert_eq!(agy.batch(&next, continued), ids(&joined));
        assert!(agy.expose(&next, continued));
        agy.answer(&next, continued);
        assert_continued_once(&agy, &first, &next, continued, &joined, &[]);
    }

    #[test]
    fn antigravity_final_quota_check_without_capacity_releases_the_waiting_messages() {
        let agy = Agy::new();
        let (first, joined) = agy.refused_batch(&[(83, "Second message.")]);
        agy.set(&first, "$.quota_recovery.probes", 23);
        agy.pass_reset(&first);
        assert_eq!(agy.due(), Some(first.id.clone()), "the 24th check");
        assert!(agy.held(&joined[0]));
        // No room at the last check: its claim window closes, no further check
        // is scheduled, and the waiting message is the topic's next turn.
        let closed = Utc::now().timestamp() - 60;
        agy.set(&first, "$.quota_recovery.last_probe", closed);
        assert!(!agy.held(&joined[0]));
        assert!(agy.due().is_none() && agy.claim(&first).is_none());
        assert_eq!(agy.read(&first).phase, Phase::Rejected);
        assert_eq!(agy.queued(), ids(&joined));
        assert_eq!(agy.stalled(), ids(&joined));
    }

    #[test]
    fn antigravity_stop_before_continuation_exposure_submits_nothing_and_keeps_the_messages() {
        let agy = Agy::new();
        let (first, joined) = agy.refused_batch(&[(83, "Second message."), (85, "Third message.")]);
        agy.pass_reset(&first);
        assert_eq!(agy.due(), Some(first.id.clone()));
        let next = agy.claim(&first).unwrap();
        let continued = agy.begin(&next);
        assert_eq!(agy.batch(&next, continued), ids(&joined));
        agy.store.stop_begin(100, "fixture-stop").unwrap();
        assert!(
            !agy.expose(&next, continued),
            "a Stop fences the continuation"
        );
        agy.finish(
            &next,
            continued,
            json!({"phase":"not_submitted","reason":"fixture"}),
        );
        assert_eq!(agy.read(&next).phase, Phase::RetainedUnsent);
        assert_eq!(agy.read(&first).phase, Phase::Rejected);
        assert!(agy.due().is_none() && agy.claim(&first).is_none());
        assert_eq!(agy.queued(), ids(&joined), "nothing the human sent is lost");
        for joined in &joined {
            assert_eq!(agy.read(joined).local_turn, None);
        }
    }

    #[test]
    fn antigravity_quota_refusal_before_work_is_continued_once_after_its_reset() {
        // agy refused a prompt that carried no native activity at all. In a
        // topic the owner selected, the original is rejected (not uncertain),
        // bound to the worker profile, and continued once after the reset by
        // one attributed turn that quotes it as history. Nothing is replayed.
        use crate::interaction::{ForegroundEngine, InteractionConfig, ReturnRoute};
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let config = |topics: Value| {
            serde_json::from_value::<InteractionConfig>(json!({
                "human_id":100,"chat_id":100,"topic_id":1,"antigravity_quota_resume_topics":topics,
                "targets":[{"topic_id":7,"name":"Design","harness":"antigravity"},
                           {"topic_id":9,"name":"Notes","harness":"codex"}],
                "antigravity_foreground":{"interaction_direct":true,"agy_cli":true,
                    "worker_command":["/fixture/agy"],
                    "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                        "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
            }))
            .unwrap()
        };
        let cfg = config(json!([7]));
        cfg.validate().unwrap();
        assert!(cfg.provider_quota_resume(ForegroundEngine::Antigravity, 7));
        assert!(!cfg.provider_quota_resume(ForegroundEngine::Muse, 7));
        assert!(!cfg.provider_quota_resume(ForegroundEngine::Antigravity, 1));
        assert_eq!(
            config(json!("all")).provider_quota_resume_candidates(ForegroundEngine::Antigravity),
            vec![7]
        );
        assert!(
            config(json!([9])).validate().is_err(),
            "only agy-routed work topics are selected"
        );
        let (_, worker) = cfg.portable_route(key).unwrap();
        let owner =
            json!({"beingRef":being,"embodimentId":"embodiment:fixture","incarnationId":"current"});
        let native = "0a767c53-7740-4b98-8bab-f00b473602bb";
        let text = "Keep building the itinerary.";
        let source = SourceInput {
            channel: "telegram:123".into(),
            event_id: "41".into(),
            update_id: Some(41),
            human_id: 100,
            target_sessions: vec![session.id],
            origin: ReturnRoute {
                chat_id: 100,
                thread_id: 7,
                message_id: Some(42),
            },
            text: text.into(),
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
        };
        let raw = json!({"update_id":41,"direct_human_text":true,"message":{
            "date":0,"message_id":42,"message_thread_id":7,
            "from":{"id":100,"is_bot":false,"first_name":"Human"},
            "chat":{"id":100,"type":"supergroup"},"text":text}});
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT OR IGNORE INTO bot_state(key,value) VALUES('telegram_identity',?1)",
                [json!({"id":123}).to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES('stop_input_epoch:41','initial')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                VALUES(41,?1,'processing',?2,?3)",
                params![raw.to_string(), store.instance_id, now_string()],
            )
            .unwrap();
        }
        let (input, _) = store
            .interaction_admit_portable_topic(
                &source,
                key,
                (
                    ForegroundEngine::Antigravity,
                    &worker.transport.source,
                    true,
                ),
                None,
            )
            .unwrap();
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: text.into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let (local, _) = store
            .begin_routed_portable(&input, &request)
            .unwrap()
            .unwrap();
        assert!(
            store
                .expose_routed_portable(
                    &input,
                    local,
                    &owner,
                    &json!({"native_session_id":native}),
                    false,
                    Default::default()
                )
                .unwrap()
        );
        let reset = Utc::now().timestamp() + 3600;
        store
            .finish_routed_portable(
                &input,
                local,
                &json!({"phase":"subscription_limited","sessionId":native,
                    "terminalObserved":true,"workObserved":false,"quotaResumeBound":true,
                    "steerSubmitted":[],"gatewayQuotaRecoveryProfile":"agy:fixture",
                    "limit":{"window":"provider_tier","resets_at":reset}}),
                None,
                None,
            )
            .unwrap();
        let (phase, profile): (String, Option<String>) = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT phase,json_extract(doc,'$.quota_recovery.profile')
                 FROM interaction_instructions WHERE id=?1",
                [&input.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            (phase.as_str(), profile.as_deref()),
            ("rejected", Some("agy:fixture"))
        );
        assert!(store.quota_continuation_bound(&input.id).unwrap());
        // Nothing is due before the reset, nor for another harness or profile.
        let due = |profile: &str, harness: Harness| {
            store
                .due_portable_quota(key, 100, profile, harness)
                .unwrap()
        };
        assert!(due("agy:fixture", Harness::Antigravity).is_none());
        let passed = Utc::now().timestamp() - 60;
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.subscription_limit.resets_at',?1)
                 WHERE id=?2",
                params![passed, input.id],
            )
            .unwrap();
        assert!(due("agy:fixture", Harness::Muse).is_none());
        assert!(due("muse:fixture", Harness::Antigravity).is_none());
        let (id, due_reset, _, pinned) = due("agy:fixture", Harness::Antigravity).unwrap();
        assert_eq!(
            (id.as_str(), due_reset, pinned.as_str()),
            (input.id.as_str(), passed, native)
        );
        assert!(
            store
                .claim_portable_quota(
                    &cfg,
                    key,
                    &id,
                    "agy:fixture",
                    passed,
                    ForegroundEngine::Muse
                )
                .unwrap()
                .is_none(),
            "a Muse continuation never claims an agy refusal"
        );
        let next = store
            .claim_portable_quota(
                &cfg,
                key,
                &id,
                "agy:fixture",
                passed,
                ForegroundEngine::Antigravity,
            )
            .unwrap()
            .unwrap();
        assert!(
            next.text
                .starts_with("The Antigravity model quota reset has been verified."),
            "{}",
            next.text
        );
        assert!(next.text.ends_with(text), "{}", next.text);
        assert!(
            super::super::session_requests::session_input_allowed_on(
                &store.conn.lock().unwrap(),
                &next.id,
                100
            )
            .unwrap()
        );
        let author = store.interaction_author(&next.id, 100).unwrap().unwrap();
        assert_eq!(
            (
                author["kind"].as_str(),
                author["harness"].as_str(),
                author["pinned_native_session"].as_str()
            ),
            (Some("quota_recovery"), Some("antigravity"), Some(native))
        );
        // One continuation per quota event; the original itself stays rejected.
        assert!(
            store
                .claim_portable_quota(
                    &cfg,
                    key,
                    &id,
                    "agy:fixture",
                    passed,
                    ForegroundEngine::Antigravity
                )
                .unwrap()
                .is_none()
        );
        assert!(due("agy:fixture", Harness::Antigravity).is_none());
        assert_eq!(
            store
                .interaction_instruction(&input.id, 100)
                .unwrap()
                .unwrap()
                .phase,
            Phase::Rejected
        );
    }

    #[test]
    fn portable_activity_requires_native_acceptance_and_can_retire_after_completion() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: "Prepare a design.".into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let local = store.record_turn_started(session.id, &request).unwrap();
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE turns SET native_thread_id='agy-native',execution_harness='antigravity',
                    execution_generation=(SELECT generation FROM conversation_entry_generations WHERE session_id=?2)
                 WHERE id=?1",
                params![local, session.id],
            ).unwrap();
            conn.execute(
                "INSERT INTO interaction_sources VALUES('source',100,NULL,'conversation','test',100,7,NULL,'{}',?1)",
                [now_string()],
            ).unwrap();
            conn.execute(
                "INSERT INTO interaction_instructions VALUES('instruction','source',?1,1,'submitting',?2,?3)",
                params![session.id, json!({
                    "local_turn":local, "target_execution":{"harness":"antigravity"},
                }).to_string(), store.instance_id],
            ).unwrap();
        }
        assert!(
            store
                .validate_owned_binding(key, 100, "agy-native")
                .is_err()
        );
        assert!(
            store
                .validate_portable_activity(key, 100, "agy-native", false)
                .is_err()
        );
        store.conn.lock().unwrap().execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_input_accepted',json('true'))",
            [],
        ).unwrap();
        assert!(
            store
                .validate_portable_activity(key, 100, "agy-native", false)
                .is_ok()
        );
        for (target, human, native) in [
            (SessionKey::new(100, Some(8)), 100, "agy-native"),
            (key, 101, "agy-native"),
            (key, 100, "other-native"),
        ] {
            assert!(
                store
                    .validate_portable_activity(target, human, native, false)
                    .is_err()
            );
            assert!(
                store
                    .validate_portable_activity(target, human, native, true)
                    .is_err()
            );
        }
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET status='completed',completed_at=?1 WHERE id=?2",
                params![now_string(), local],
            )
            .unwrap();
        assert!(
            store
                .validate_portable_activity(key, 100, "agy-native", false)
                .is_err()
        );
        assert!(
            store
                .validate_portable_activity(key, 100, "agy-native", true)
                .is_ok()
        );
    }

    #[test]
    fn general_claude_original_and_its_console_background_authorize_activity() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: "Continue the review.".into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let local = store.record_turn_started(session.id, &request).unwrap();
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE turns SET native_thread_id='claude-native',execution_harness='claude',
                    execution_generation=(SELECT generation FROM conversation_entry_generations WHERE session_id=?2)
                 WHERE id=?1",
                params![local, session.id],
            ).unwrap();
            // The general conversation's human original, as run_portable_turn records it.
            conn.execute(
                "INSERT INTO conversation_inputs(id,human_id,session_id,native_thread,phase,local_turn,retired,doc,instance_id,created_at)
                 VALUES('original',100,?1,'codex-anchor','sending',?2,0,?3,?4,?5)",
                params![session.id, local, json!({"portable":{"harness":"claude"}}).to_string(),
                    store.instance_id, now_string()],
            ).unwrap();
        }
        assert!(
            store
                .validate_portable_activity(key, 100, "claude-native", false)
                .is_ok()
        );
        assert!(
            store
                .validate_portable_activity(key, 101, "claude-native", false)
                .is_err()
        );
        assert!(
            store
                .validate_portable_activity(key, 100, "other-native", false)
                .is_err()
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE conversation_inputs SET phase='claude_replied'", [])
            .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET status='completed',completed_at=?1 WHERE id=?2",
                params![now_string(), local],
            )
            .unwrap();
        assert!(
            store
                .validate_portable_activity(key, 100, "claude-native", false)
                .is_err()
        );
        assert!(
            store
                .validate_portable_activity(key, 100, "claude-native", true)
                .is_ok()
        );
        // After the turn, the console's background card names the same native session.
        assert!(
            store
                .validate_portable_background_activity(key, 100, "claude-native", false)
                .is_ok()
        );
        for (target, human, native) in [
            (SessionKey::new(100, Some(8)), 100, "claude-native"),
            (key, 101, "claude-native"),
            (key, 100, "other-native"),
        ] {
            assert!(
                store
                    .validate_portable_background_activity(target, human, native, false)
                    .is_err()
            );
        }
        // A later native session supersedes the old card, which may still be retired.
        let later = store.record_turn_started(session.id, &request).unwrap();
        store.conn.lock().unwrap().execute(
            "UPDATE turns SET native_thread_id='claude-successor',execution_harness='claude' WHERE id=?1",
            [later]).unwrap();
        assert!(
            store
                .validate_portable_background_activity(key, 100, "claude-native", false)
                .is_err()
        );
        assert!(
            store
                .validate_portable_background_activity(key, 100, "claude-native", true)
                .is_ok()
        );
        assert!(
            store
                .validate_portable_background_activity(key, 100, "claude-successor", false)
                .is_ok()
        );
    }

    #[test]
    fn claude_native_renewal_preserves_pending_handoffs_and_selects_only_the_successor()
    -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults)?;
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults)?;
        let prior = Uuid::new_v4();
        let next = Uuid::new_v4();
        let original = Uuid::new_v4();
        let insert = |native: Option<Uuid>| -> Result<i64> {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO turns(session_id,from_user_id,prompt,status,started_at,
                    execution_generation,execution_harness,native_thread_id)
                 SELECT ?1,100,'fixture','completed',?2,generation,'claude',?3
                 FROM conversation_entry_generations WHERE session_id=?1",
                params![session.id, now_string(), native.map(|id| id.to_string())],
            )?;
            Ok(conn.last_insert_rowid())
        };
        let old = insert(Some(prior))?;
        {
            let conn = store.conn.lock().unwrap();
            conn.execute("INSERT INTO interaction_session_requests
                          (id,human_id,caller_chat,caller_topic,parent_instruction,target_instruction,phase,doc)
                          VALUES('pending',100,100,7,'parent','target','requested','{}')", [])?;
        }
        let first = insert(None)?;
        assert_eq!(
            store.topic_native_predecessor(first)?.as_deref(),
            Some(prior.to_string().as_str())
        );
        assert!(!store.renew_claude_native(key, 101, prior, original)?);
        assert!(!store.renew_claude_native(key, 100, next, original)?);
        assert!(store.renew_claude_native(key, 100, prior, original)?);
        assert!(!store.renew_claude_native(key, 100, prior, original)?);
        assert!(store.topic_native_predecessor(first)?.is_none());
        let bound = insert(Some(next))?;
        assert!(store.topic_native_predecessor(bound)?.is_none());
        let second = insert(None)?;
        assert!(!store.renew_claude_native(key, 100, next, original)?);
        assert_eq!(
            store.topic_native_predecessor(second)?.as_deref(),
            Some(next.to_string().as_str())
        );
        let conn = store.conn.lock().unwrap();
        let (same_generation, cut, pending): (bool, i64, String) = conn.query_row(
            "SELECT (SELECT count(DISTINCT execution_generation)=1 FROM turns WHERE session_id=?1),
                (SELECT predecessor_turn FROM claude_native_renewals WHERE session_id=?1),
                (SELECT phase FROM interaction_session_requests WHERE id='pending')",
            [session.id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(
            (same_generation, cut, pending),
            (true, old, "requested".into())
        );
        Ok(())
    }

    /// The console's transcript is no receipt for a correction's marked reply.
    /// Its worker dies before or after the hand-off, or before it confirmed the
    /// correction at all: the reply reaches the human once in every case.
    #[test]
    fn a_dead_worker_s_correction_reply_is_recovered_once_by_its_own_route() -> Result<()> {
        use super::super::topic_publications::ConsoleReceipt as Receipt;
        use crate::interaction::{ForegroundEngine, InteractionConfig, ReturnRoute};
        for case in [
            "handed over",
            "not handed over",
            "not confirmed",
            "the turn's answer",
            "the turn completed without it",
            "the turn completed and left it unanswered",
        ] {
            let file = tempfile::NamedTempFile::new()?;
            let defaults = super::super::tests::defaults();
            let store = Store::open(file.path(), &[100], &defaults)?;
            let key = SessionKey::new(100, Some(7));
            let session = store.ensure_session(key, 100, &defaults)?;
            let being = format!("dm:being:v1:{}", "A".repeat(43));
            let cfg: InteractionConfig = serde_json::from_value(json!({
                "human_id":100,"chat_id":100,"topic_id":1,
                "targets":[{"topic_id":7,"name":"Design","harness":"claude"}],
                "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                    "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                        "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
            }))?;
            let (_, worker) = cfg.portable_route(key).unwrap();
            let owner = json!({"beingRef":being,"embodimentId":"embodiment:fixture","incarnationId":"current"});
            let native = Uuid::new_v4();
            store.conn.lock().unwrap().execute(
                "INSERT INTO bot_state(key,value) VALUES('telegram_identity',?1)",
                [json!({"id":123}).to_string()],
            )?;
            let admit = |update: i64| -> Result<Instruction> {
                let source = SourceInput {
                    channel: "telegram:123".into(),
                    event_id: update.to_string(),
                    update_id: Some(update),
                    human_id: 100,
                    target_sessions: vec![session.id],
                    origin: ReturnRoute {
                        chat_id: 100,
                        thread_id: 7,
                        message_id: Some(update),
                    },
                    text: format!("Source {update}"),
                    telegram_files: vec![],
                    telegram_album_members: vec![],
                    tribu_source: None,
                    transcription: None,
                };
                let raw = json!({"update_id":update,"direct_human_text":true,"message":{
                    "date":0,"message_id":update,"message_thread_id":7,"from":{"id":100,"is_bot":false,"first_name":"Human"},
                    "chat":{"id":100,"type":"supergroup"},"text":source.text}});
                let conn = store.conn.lock().unwrap();
                conn.execute(
                    "INSERT INTO bot_state(key,value) VALUES(?1,'initial')",
                    [format!("stop_input_epoch:{update}")],
                )?;
                conn.execute(
                    "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                    VALUES(?1,?2,'processing',?3,?4)",
                    params![update, raw.to_string(), store.instance_id, now_string()],
                )?;
                drop(conn);
                Ok(store
                    .interaction_admit_portable_topic(
                        &source,
                        key,
                        (ForegroundEngine::Claude, &worker.transport.source, false),
                        None,
                    )?
                    .0)
            };
            let root = admit(41)?;
            let request = TurnRequest {
                session_key: key,
                from_user_id: 100,
                prompt: root.text.clone(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            };
            let (local, _) = store.begin_routed_portable(&root, &request)?.unwrap();
            assert!(store.expose_routed_portable(
                &root,
                local,
                &owner,
                &json!({"native_session_id":native,"native_session_scope":"a".repeat(64),
                    "residentAttempt":Uuid::new_v4(),"residentOutputCursor":1}),
                false,
                Default::default()
            )?);
            let steer = admit(42)?;
            let correction = Uuid::parse_str(&steer.id)?;
            store.interaction_transport(&steer.id, 100, local, Phase::Steering, None)?;
            let confirmed = !matches!(case, "not confirmed" | "the turn completed without it");
            if confirmed {
                store.acknowledge_claude_steer(&root, local, &[&steer.id], None, false)?;
            }
            let reply = Uuid::new_v4();
            let offer = |key, session| {
                store.recover_unsent_claude_correction(key, 100, correction, session, reply, "Sí.")
            };
            if case == "handed over" {
                let sent =
                    store.record_live_claude_correction(&root, local, correction, reply, "Sí.")?;
                assert_eq!(sent.len(), 1);
                assert_eq!(offer(key, native)?.0, Receipt::Same);
            } else {
                // The worker may still hand it over.
                assert_eq!(offer(key, native)?.0, Receipt::Running, "{case}");
            }
            let outcome = if case == "the turn's answer" {
                json!({"phase":"completed","sessionId":native,"text":"Sí.","steerSubmitted":[steer.id],
                    "steerResults":[{"ids":[steer.id],"text":null}]})
            } else if case.starts_with("the turn completed") {
                json!({"phase":"completed","sessionId":native,"text":"Listo.","steerSubmitted":[steer.id]})
            } else {
                json!({"phase":"uncertain","sessionId":native,"steerSubmitted":[steer.id]})
            };
            store.finish_routed_portable(&root, local, &outcome, None, None)?;
            let fenced: Option<bool> = store.conn.lock().unwrap().query_row(
                "SELECT json_extract(doc,'$.native_claude_resume_fenced')
                 FROM interaction_instructions WHERE id=?1",
                [&root.id],
                |row| row.get(0),
            )?;
            let unanswered = case == "the turn completed and left it unanswered";
            assert_eq!(fenced, unanswered.then_some(true), "{case}");
            if !confirmed {
                store.interaction_transport(&steer.id, 100, local, Phase::Uncertain, None)?;
            }
            assert_eq!(offer(key, Uuid::new_v4())?.0, Receipt::Missing);
            assert_eq!(
                offer(SessionKey::new(100, Some(8)), native)?.0,
                Receipt::Missing
            );
            let (receipt, sent) = offer(key, native)?;
            if matches!(case, "handed over" | "the turn's answer") {
                assert_eq!((receipt, sent.len()), (Receipt::Same, 0), "{case}");
            } else {
                assert_eq!((receipt, sent.len()), (Receipt::New, 1), "{case}");
                assert_eq!(sent[0].origin.message_id, Some(42));
                assert_eq!(sent[0].body, "Sí.");
                assert_eq!(sent[0].internal, Some(false));
            }
            assert_eq!(offer(key, native)?.0, Receipt::Same);
            // A worker that comes back with the same reply adds nothing.
            assert!(
                store
                    .record_live_claude_correction(&root, local, correction, reply, "Sí.")?
                    .is_empty()
            );
        }
        Ok(())
    }

    #[test]
    fn owner_recovers_an_idle_claude_queue_on_its_completed_native_session() -> Result<()> {
        use crate::interaction::{ForegroundEngine, InteractionConfig, ReturnRoute};
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults)?;
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults)?;
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":7,"name":"Design","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))?;
        let (_, worker) = cfg.portable_route(key).unwrap();
        let owner =
            json!({"beingRef":being,"embodimentId":"embodiment:fixture","incarnationId":"current"});
        let native = "2490f942-7224-4221-8985-1219a0ae42f8";
        store.conn.lock().unwrap().execute(
            "INSERT INTO bot_state(key,value) VALUES('telegram_identity',?1)",
            [json!({"id":123}).to_string()],
        )?;
        let admit = |update: i64| -> Result<Instruction> {
            let source = SourceInput {
                channel: "telegram:123".into(),
                event_id: update.to_string(),
                update_id: Some(update),
                human_id: 100,
                target_sessions: vec![session.id],
                origin: ReturnRoute {
                    chat_id: 100,
                    thread_id: 7,
                    message_id: Some(update),
                },
                text: format!("Source {update}"),
                telegram_files: vec![],
                telegram_album_members: vec![],
                tribu_source: None,
                transcription: None,
            };
            let raw = json!({"update_id":update,"direct_human_text":true,"message":{
                "date":0,"message_id":update,"message_thread_id":7,"from":{"id":100,"is_bot":false,"first_name":"Human"},
                "chat":{"id":100,"type":"supergroup"},"text":source.text}});
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES(?1,'initial')",
                [format!("stop_input_epoch:{update}")],
            )?;
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                VALUES(?1,?2,'processing',?3,?4)",
                params![update, raw.to_string(), store.instance_id, now_string()],
            )?;
            drop(conn);
            Ok(store
                .interaction_admit_portable_topic(
                    &source,
                    key,
                    (ForegroundEngine::Claude, &worker.transport.source, false),
                    None,
                )?
                .0)
        };
        let first = admit(41)?;
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: first.text.clone(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let (failed, _) = store.begin_routed_portable(&first, &request)?.unwrap();
        store.finish_routed_portable(
            &first,
            failed,
            &json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"}),
            None,
            None,
        )?;
        assert!(store.interaction_recover_telegram_owner(&first.id, 100)?);
        let first = store.interaction_instruction(&first.id, 100)?.unwrap();
        assert!(first.recovered_claude_session.is_none());

        let (local, _) = store.begin_routed_portable(&first, &request)?.unwrap();
        let attempt = Uuid::new_v4();
        assert!(store.expose_routed_portable(
            &first,
            local,
            &owner,
            &json!({"native_session_id":native,"native_session_scope":"a".repeat(64),
                "residentAttempt":attempt,"residentOutputCursor":1}),
            false,
            Default::default()
        )?);
        let later = admit(42)?;
        store.interaction_transport(&later.id, 100, local, Phase::Steering, None)?;
        assert!(store.interaction_requeue_steer(&later.id, 100, local)?);
        store.interaction_unfinished(&later.id, 100)?;
        assert!(!store.interaction_recover_telegram_owner(&later.id, 100)?);
        let live_recovery = admit(49)?;
        store.interaction_unfinished(&live_recovery.id, 100)?;
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "UPDATE interaction_instructions
             SET doc=json_set(doc,'$.native_input_accepted',json('true')) WHERE id=?1",
            [&first.id],
        )?;
        conn.execute(
            "INSERT OR REPLACE INTO bot_state(key,value) VALUES(?1,json_quote(?2))",
            params![format!("execution_root:{local}"), first.id],
        )?;
        drop(conn);
        assert!(store.interaction_recover_telegram_owner(&live_recovery.id, 100)?);
        let pinned = store
            .interaction_instruction(&live_recovery.id, 100)?
            .unwrap();
        assert_eq!(pinned.recovered_claude_session.as_deref(), Some(native));
        assert_eq!(pinned.phase, Phase::Queued);
        assert!(!store.interaction_recover_telegram_owner(&live_recovery.id, 100)?);
        #[cfg(target_os = "linux")]
        {
            store.finish_routed_portable(
                &first,
                local,
                &json!({"phase":"uncertain","sessionId":native}),
                None,
                None,
            )?;
            let candidate = store
                .pending_claude_resume_boundary(session.id, 100)?
                .unwrap();
            assert_eq!(candidate.0, first.id);
            assert_eq!(candidate.1, attempt);
            assert_eq!(candidate.2, native);
            assert!(
                store
                    .pending_claude_resume_boundary(session.id, 101)?
                    .is_none()
            );
            let blocked = admit(45)?;
            let (blocked_turn, _) = store.begin_routed_portable(&blocked, &request)?.unwrap();
            store.finish_routed_portable(
                &blocked,
                blocked_turn,
                &json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"}),
                None,
                None,
            )?;
            assert!(!store.interaction_recover_telegram_owner(&blocked.id, 100)?);
            let receipt = ConsoleTerminalReceipt {
                input_id: Uuid::parse_str(&first.id)?,
                session_id: Uuid::parse_str(native)?,
                root_id: Uuid::new_v4(),
                answer_id: Uuid::new_v4(),
                terminal_id: Uuid::new_v4(),
                text: "Recovered fixture reply".into(),
            };
            assert!(
                store
                    .recover_claude_console_terminal(
                        &first,
                        local,
                        Uuid::new_v4(),
                        &receipt,
                        cfg.entry()
                    )
                    .is_err()
            );
            store.recover_claude_console_terminal(&first, local, attempt, &receipt, cfg.entry())?;
            assert!(
                store
                    .recover_claude_console_terminal(&first, local, attempt, &receipt, cfg.entry())?
                    .is_empty()
            );
            let result_count: i64 = store.conn.lock().unwrap().query_row(
                "SELECT count(*) FROM interaction_results WHERE local_turn=?1 AND body=?2",
                params![local, receipt.text],
                |row| row.get(0),
            )?;
            assert_eq!(result_count, 1);
            let refused = admit(50)?;
            let conn = store.conn.lock().unwrap();
            let refused_turn: i64 = conn.query_row(
                "INSERT INTO turns(session_id,from_user_id,prompt,status,started_at,native_thread_id,
                    execution_harness,execution_native_scope,execution_generation,execution_body)
                 SELECT session_id,from_user_id,'Unsubmitted draft','failed',started_at,native_thread_id,
                    execution_harness,execution_native_scope,execution_generation,execution_body
                   FROM turns WHERE id=?1 RETURNING id",
                [local], |row| row.get(0),
            )?;
            conn.execute(
                "UPDATE interaction_instructions SET phase='rejected',doc=json_set(doc,
                     '$.phase','rejected','$.local_turn',?2,'$.native_thread',?3) WHERE id=?1",
                params![refused.id, refused_turn, native],
            )?;
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES(?1,json_quote(?2))",
                params![format!("execution_root:{refused_turn}"), refused.id],
            )?;
            drop(conn);
            assert!(store.interaction_recover_telegram_owner(&blocked.id, 100)?);
            let ready = store.interaction_instruction(&blocked.id, 100)?.unwrap();
            assert_eq!(ready.recovered_claude_session.as_deref(), Some(native));
            assert_eq!(
                store
                    .interaction_instruction(&refused.id, 100)?
                    .unwrap()
                    .phase,
                Phase::Rejected
            );
            let conn = store.conn.lock().unwrap();
            conn.execute("DELETE FROM turns WHERE id=?1", [refused_turn])?;
            conn.execute(
                "DELETE FROM bot_state WHERE key=?1",
                [format!("execution_root:{refused_turn}")],
            )?;
            drop(conn);
            let correction = admit(47)?;
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE interaction_instructions
                 SET phase='accepted',doc=json_set(doc,'$.phase','accepted',
                     '$.local_turn',?2,'$.native_thread',?3) WHERE id=?1",
                params![correction.id, local, native],
            )?;
            conn.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,
                     '$.native_claude_resume_fenced',json('true')) WHERE id=?1",
                [&first.id],
            )?;
            conn.execute(
                "INSERT OR REPLACE INTO bot_state(key,value) VALUES(?1,json_quote(?2))",
                params![format!("execution_root:{local}"), first.id],
            )?;
            drop(conn);
            let unanswered = ConsoleUnansweredReceipt {
                input_id: Uuid::parse_str(&correction.id)?,
                session_id: Uuid::parse_str(native)?,
                root_id: Uuid::new_v4(),
            };
            assert!(
                store
                    .reconcile_unanswered_console_correction(
                        &correction,
                        &first.id,
                        local,
                        Uuid::new_v4(),
                        &unanswered,
                    )
                    .is_err()
            );
            store.reconcile_unanswered_console_correction(
                &correction,
                &first.id,
                local,
                attempt,
                &unanswered,
            )?;
            let retained = store.interaction_instruction(&correction.id, 100)?.unwrap();
            assert_eq!(retained.phase, Phase::Accepted);
            let conn = store.conn.lock().unwrap();
            let fence: (Option<bool>, String, i64) = conn.query_row(
                "SELECT json_extract(doc,'$.native_claude_resume_fenced'),
                    json_extract(doc,'$.native_claude_resume_reconciliation.reply'),
                    (SELECT count(*) FROM interaction_results WHERE local_turn=?2)
                 FROM interaction_instructions WHERE id=?1",
                params![first.id, local],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            assert_eq!(fence, (None, "unconfirmed".into(), 1));
            drop(conn);
            let late = admit(48)?;
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE interaction_instructions SET phase='uncertain',
                   doc=json_set(doc,'$.phase','uncertain','$.local_turn',?2,'$.native_thread',?3)
                 WHERE id=?1",
                params![late.id, local, native],
            )?;
            conn.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,
                   '$.native_claude_resume_fenced',json('true')) WHERE id=?1",
                [&first.id],
            )?;
            drop(conn);
            let late_reply = ConsoleTerminalReceipt {
                input_id: Uuid::parse_str(&late.id)?,
                session_id: Uuid::parse_str(native)?,
                root_id: Uuid::new_v4(),
                answer_id: Uuid::new_v4(),
                terminal_id: Uuid::new_v4(),
                text: "Late correction answer".into(),
            };
            assert!(
                store
                    .recover_late_claude_correction(
                        &late,
                        &first.id,
                        local,
                        Uuid::new_v4(),
                        &late_reply
                    )
                    .is_err()
            );
            let recovered = store.recover_late_claude_correction(
                &late,
                &first.id,
                local,
                attempt,
                &late_reply,
            )?;
            assert_eq!(recovered.len(), 1);
            assert!(
                store
                    .recover_late_claude_correction(&late, &first.id, local, attempt, &late_reply)
                    .is_err()
            );
            let retained = store.interaction_instruction(&late.id, 100)?.unwrap();
            assert_eq!(retained.phase, Phase::Accepted);
            assert_eq!(
                retained.native_turn.as_deref(),
                Some(format!("gateway:claude:{}", late.id).as_str())
            );
        }
        #[cfg(not(target_os = "linux"))]
        store.finish_routed_portable(
            &first,
            local,
            &json!({"phase":"completed","sessionId":native,"text":"Fixture reply"}),
            None,
            None,
        )?;
        assert!(!store.interaction_recover_telegram_owner(&later.id, 101)?);
        assert!(store.interaction_recover_telegram_owner(&later.id, 100)?);
        let queued = admit(43)?;
        assert!(store.interaction_recover_telegram_owner(&queued.id, 100)?);
        for input in [&later, &queued] {
            let retained = store.interaction_instruction(&input.id, 100)?.unwrap();
            assert_eq!(retained.phase, Phase::Queued);
            assert_eq!(retained.recovered_claude_session.as_deref(), Some(native));
            assert!(retained.local_turn.is_none() && retained.native_turn.is_none());
        }
        let uncertain = admit(44)?;
        store.interaction_transport(&uncertain.id, 100, local, Phase::Steering, None)?;
        store.interaction_transport(&uncertain.id, 100, local, Phase::Uncertain, None)?;
        assert!(!store.interaction_recover_telegram_owner(&uncertain.id, 100)?);
        assert!(!store.interaction_recover_telegram_owner(&first.id, 100)?);
        let request = TurnRequest {
            prompt: later.text.clone(),
            ..request
        };
        let (next, _) = store.begin_routed_portable(&later, &request)?.unwrap();
        // An adapter can allocate another session ID before its send fence.
        // That ID must never receive the original in the current generation.
        assert!(!store.expose_routed_portable(
            &later,
            next,
            &owner,
            &json!({"native_session_id":Uuid::new_v4(),"native_session_scope":"a".repeat(64)}),
            false,
            Default::default(),
        )?);
        assert_eq!(
            store
                .interaction_instruction(&later.id, 100)?
                .unwrap()
                .phase,
            Phase::Queued
        );
        assert!(store.expose_routed_portable(
            &later,
            next,
            &owner,
            &json!({"native_session_id":native,"native_session_scope":"a".repeat(64)}),
            false,
            Default::default(),
        )?);
        Ok(())
    }

    #[test]
    fn storeless_goose_worker_takes_every_turn_with_a_fresh_native_session() -> Result<()> {
        // The deploy canary on a storeless Goose slot starts a fresh native
        // session every turn. Its earlier session must not fence the next turn
        // at exposure, while a resumable (ACP topic store) worker still is.
        use crate::interaction::{ForegroundEngine, InteractionConfig, ReturnRoute};
        let file = tempfile::NamedTempFile::new()?;
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults)?;
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults)?;
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":7,"name":"Canary","harness":"goose"}],
            "goose_foreground":{"interaction_direct":true,"worker_command":["/fixture/canary"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))?;
        let (_, worker) = cfg.portable_route(key).unwrap();
        let owner =
            json!({"beingRef":being,"embodimentId":"embodiment:fixture","incarnationId":"current"});
        store.conn.lock().unwrap().execute(
            "INSERT INTO bot_state(key,value) VALUES('telegram_identity',?1)",
            [json!({"id":123}).to_string()],
        )?;
        let admit = |update: i64| -> Result<Instruction> {
            let source = SourceInput {
                channel: "telegram:123".into(),
                event_id: update.to_string(),
                update_id: Some(update),
                human_id: 100,
                target_sessions: vec![session.id],
                origin: ReturnRoute {
                    chat_id: 100,
                    thread_id: 7,
                    message_id: Some(update),
                },
                text: format!("Canary {update}"),
                telegram_files: vec![],
                telegram_album_members: vec![],
                tribu_source: None,
                transcription: None,
            };
            let raw = json!({"update_id":update,"direct_human_text":true,"message":{
                "date":0,"message_id":update,"message_thread_id":7,"from":{"id":100,"is_bot":false,"first_name":"Human"},
                "chat":{"id":100,"type":"supergroup"},"text":source.text}});
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES(?1,'initial')",
                [format!("stop_input_epoch:{update}")],
            )?;
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                VALUES(?1,?2,'processing',?3,?4)",
                params![update, raw.to_string(), store.instance_id, now_string()],
            )?;
            drop(conn);
            Ok(store
                .interaction_admit_portable_topic(
                    &source,
                    key,
                    (ForegroundEngine::Goose, &worker.transport.source, false),
                    None,
                )?
                .0)
        };
        let request = |input: &Instruction| TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: input.text.clone(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        for (update, native) in [(41, "canary-first"), (42, "canary-second")] {
            let input = admit(update)?;
            let (local, _) = store
                .begin_routed_portable(&input, &request(&input))?
                .unwrap();
            assert!(
                store.expose_routed_portable(
                    &input,
                    local,
                    &owner,
                    &json!({"native_session_id":native}),
                    false,
                    Default::default(),
                )?,
                "a fresh session on turn {update} was fenced"
            );
            store.finish_routed_portable(
                &input,
                local,
                &json!({"phase":"completed","sessionId":native,"text":"Canary reply"}),
                None,
                None,
            )?;
        }
        // A resumable Goose topic adapter that changes the topic's session is
        // still refused before anything reaches it.
        let resumable = admit(43)?;
        let (local, _) = store
            .begin_routed_portable(&resumable, &request(&resumable))?
            .unwrap();
        assert_eq!(
            store.topic_native_predecessor(local)?.as_deref(),
            Some("canary-second")
        );
        assert!(!store.expose_routed_portable(
            &resumable,
            local,
            &owner,
            &json!({"native_session_id":"another-session","adapter":"goose",
                "workspace":session.cwd.to_str().unwrap(),"store_id":Uuid::new_v4()}),
            false,
            Default::default(),
        )?);
        assert_eq!(
            store
                .interaction_instruction(&resumable.id, 100)?
                .unwrap()
                .phase,
            Phase::Queued
        );
        Ok(())
    }

    #[test]
    fn settled_telegram_input_is_valid_only_for_its_exact_native_parent() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let key = SessionKey::new(100, Some(7));
        let source = SourceInput {
            channel: "telegram:123".into(),
            event_id: "41".into(),
            update_id: Some(41),
            human_id: 100,
            target_sessions: vec![],
            origin: crate::interaction::ReturnRoute {
                chat_id: 100,
                thread_id: 7,
                message_id: Some(42),
            },
            text: "Coordinate the design.".into(),
            telegram_files: vec![],
            telegram_album_members: Vec::new(),
            tribu_source: None,
            transcription: None,
        };
        let conn = store.conn.lock().unwrap();
        let raw = json!({"update_id":41,"direct_human_text":true,"message":{
            "date":0,"message_id":42,"message_thread_id":7,
            "from":{"id":100,"is_bot":false,"first_name":"Human"},
            "chat":{"id":100,"type":"supergroup"},"text":source.text}});
        conn.execute(
            "INSERT INTO bot_state(key,value) VALUES('telegram_identity',?1),
            ('stop_input_epoch:41','initial')",
            [json!({"id":123}).to_string()],
        )
        .unwrap();
        conn.execute("INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,turn_id,updated_at)
            VALUES(41,?1,'settled','fixture',46,'2026-11-28')", [raw.to_string()]).unwrap();
        assert_eq!(telegram_original_epoch(&conn, &source, key).unwrap(), None);
        assert_eq!(
            telegram_original_epoch_on(&conn, &source, key, Some((45, "native", "turn")), false)
                .unwrap(),
            None
        );
        assert_eq!(
            telegram_original_epoch_on(&conn, &source, key, Some((46, "native", "turn")), false)
                .unwrap()
                .as_deref(),
            Some("initial")
        );
        conn.execute(
            "UPDATE incoming_updates SET status='undetermined' WHERE update_id=41",
            [],
        )
        .unwrap();
        assert_eq!(
            telegram_original_epoch_on(&conn, &source, key, Some((46, "native", "turn")), false)
                .unwrap(),
            None
        );
        conn.execute(
            "INSERT INTO native_input_receipts VALUES(41,'native','turn','2026-11-28')",
            [],
        )
        .unwrap();
        assert_eq!(telegram_original_epoch(&conn, &source, key).unwrap(), None);
        for parent in [
            (45, "native", "turn"),
            (46, "other", "turn"),
            (46, "native", "other"),
        ] {
            assert_eq!(
                telegram_original_epoch_on(&conn, &source, key, Some(parent), false).unwrap(),
                None
            );
        }
        assert_eq!(
            telegram_original_epoch_on(&conn, &source, key, Some((46, "native", "turn")), false)
                .unwrap()
                .as_deref(),
            Some("initial")
        );
    }

    #[test]
    fn topic_continuity_includes_uncertain_predecessors_and_respects_explicit_generation() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let owner = store
            .ensure_session(SessionKey::new(100, Some(7)), 100, &defaults)
            .unwrap();
        let conn = store.conn.lock().unwrap();
        let turn = |harness, generation, status, native| {
            conn.query_row(
                "INSERT INTO turns (session_id,from_user_id,prompt,status,started_at,native_thread_id,
                   execution_harness,execution_generation)
                 VALUES (?1,100,'test',?2,'2026-11-30',?3,?4,?5) RETURNING id",
                params![owner.id, status, native, harness, generation], |row| row.get::<_, i64>(0),
            ).unwrap()
        };
        for harness in ["claude", "antigravity", "qwen", "minimax", "muse", "goose"] {
            turn(harness, "before-reset", "completed", Some("older"));
            turn(harness, "before-reset", "failed", Some("latest"));
            turn(harness, "before-reset", "failed", None);
            let local = turn(harness, "before-reset", "running", None);
            assert_eq!(
                topic_native_predecessor_on(&conn, local)
                    .unwrap()
                    .as_deref(),
                Some("latest")
            );
            let renewed = turn(harness, "after-reset", "running", None);
            assert_eq!(topic_native_predecessor_on(&conn, renewed).unwrap(), None);
        }
    }

    #[test]
    fn bounded_acp_continuation_keeps_the_harness_topic_generation_and_signed_body() {
        assert_eq!(serde_json::to_value(Harness::MiniMax).unwrap(), "minimax");
        assert_eq!(
            serde_json::from_value::<Harness>(json!("minimax")).unwrap(),
            Harness::MiniMax
        );
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let topic = |id| {
            store
                .ensure_session(SessionKey::new(100, Some(id)), 100, &defaults)
                .unwrap()
                .id
        };
        let current = topic(7);
        let foreign = topic(8);
        let body = json!({"beingRef":"compaii","embodimentId":"qwen-itaca",
            "incarnationId":"current","manifestHash":"selected"});
        let add = |session, harness, generation, identity: &Value, native| {
            store.conn.lock().unwrap().query_row(
                "INSERT INTO turns (session_id,from_user_id,prompt,status,started_at,native_thread_id,
                   execution_harness,execution_generation,execution_body)
                 VALUES (?1,100,'test','completed','2026-11-28',?2,?3,?4,?5) RETURNING id",
                params![session, native, harness, generation, identity.to_string()],
                |row| row.get::<_, i64>(0),
            ).unwrap()
        };
        let mut previous_manifest = body.clone();
        previous_manifest["manifestHash"] = json!("earlier");
        add(
            current,
            "qwen",
            "active",
            &previous_manifest,
            Some("retained"),
        );
        add(foreign, "qwen", "active", &body, Some("other-topic"));
        add(current, "qwen", "retired", &body, Some("other-generation"));
        add(current, "claude", "active", &body, Some("other-harness"));
        let mut previous_body = body.clone();
        previous_body["incarnationId"] = json!("earlier");
        add(
            current,
            "qwen",
            "active",
            &previous_body,
            Some("other-incarnation"),
        );
        add(current, "minimax", "active", &body, Some("minimax-native"));
        add(current, "qwen", "active", &body, None);
        let local = add(current, "qwen", "active", &body, None);
        assert_eq!(
            store
                .routed_bounded_acp_continuation(local, Harness::Qwen, &body, "/workspace")
                .unwrap()
                .as_deref(),
            Some("retained")
        );
        assert_eq!(
            store
                .routed_bounded_acp_continuation(local, Harness::MiniMax, &body, "/workspace")
                .unwrap()
                .as_deref(),
            Some("minimax-native")
        );
    }

    #[test]
    fn claude_checkpoint_reads_a_direct_codex_exchange_from_the_same_owned_topic() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        store.set_session_codex_thread(key, "codex-native").unwrap();
        let conn = store.conn.lock().unwrap();
        let (prior, current) = {
            let request = TurnRequest {
                session_key: key,
                from_user_id: 100,
                prompt: "Review the project.".into(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            };
            let prior =
                super::super::record_turn_started_on(&conn, session.id, &request, None).unwrap();
            conn.execute(
                "UPDATE turns SET status='completed',native_thread_id='codex-native' WHERE id=?1",
                [prior],
            )
            .unwrap();
            let current =
                super::super::record_turn_started_on(&conn, session.id, &request, None).unwrap();
            (prior, current)
        };
        let input = json!({"direct_human_text":true,"message":{"chat":{"id":100},"from":{"id":100},
            "message_thread_id":7,"text":"Review the project."}});
        conn.execute("INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,turn_id,updated_at)
          VALUES(1,?1,'settled','fixture',?2,'2026-11-27')", params![input.to_string(),prior]).unwrap();
        conn.execute("INSERT INTO native_input_receipts(update_id,native_thread,native_turn,observed_at) VALUES(1,'codex-native','turn','2026-11-27')",[]).unwrap();
        conn.execute("INSERT INTO interaction_native_messages(native_thread,native_turn,item_id,local_turn,phase,text,observed_at)
          VALUES('codex-native','turn','final',?1,'final_answer','I can update it next.','2026-11-27')", [prior]).unwrap();
        let body = json!({"beingRef":"same","embodimentId":"claude"});
        assert_eq!(
            claude_history_seed_on(&conn, current, &body).unwrap(),
            Some(
                json!({"turn":prior,"human":"Review the project.","assistant":"I can update it next.","harness":"codex"})
            )
        );
        conn.execute("UPDATE incoming_updates SET payload_json=json_remove(payload_json,'$.direct_human_text')",[]).unwrap();
        assert!(
            claude_history_seed_on(&conn, current, &body)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn claude_owned_workspace_change_preserves_the_parked_native_binding() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        store.ensure_session(key, 100, &defaults).unwrap();
        store
            .set_session_codex_thread(key, "retained-codex-thread")
            .unwrap();
        let binding = store.conversation_request_binding(100, key).unwrap();
        let workspace = tempfile::TempDir::new().unwrap();
        assert!(
            store
                .set_owned_session_cwd(key, 101, workspace.path())
                .is_err()
        );
        store
            .set_owned_session_cwd(key, 100, workspace.path())
            .unwrap();
        assert_eq!(
            store.get_session(key).unwrap().unwrap().cwd,
            workspace.path()
        );
        assert_eq!(
            store.conversation_request_binding(100, key).unwrap(),
            binding
        );
    }

    #[test]
    fn claude_history_seed_is_the_exact_owned_exchange_in_the_current_generation() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let body = json!({"beingRef":"same","embodimentId":"claude"});
        let (prior, current) = {
            let conn = store.conn.lock().unwrap();
            let record = |status: &str| {
                conn.query_row(
                    "INSERT INTO turns(session_id,from_user_id,prompt,status,assistant_text,started_at,
                         execution_harness,execution_generation,execution_body,native_thread_id)
                     SELECT ?1,100,'Synthetic wrapper',?2,'I can update the layout next.','2026-11-27',
                         'claude',generation,?3,'native-thread' FROM conversation_entry_generations WHERE session_id=?1
                     RETURNING id",
                    params![session.id, status, body.to_string()],
                    |r| r.get::<_, i64>(0),
                ).unwrap()
            };
            let prior = record("completed");
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES(?1,?2)",
                params![
                    format!("execution_root:{prior}"),
                    json!("instruction").to_string()
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO interaction_sources
                (id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                VALUES('original',100,'telegram:100','original',100,7,?1,'2026-11-27')",
                [json!({"text":"Review the layout."}).to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO interaction_instructions
                (id,input_id,session_id,sequence,phase,doc,instance_id)
                VALUES('instruction','original',?1,1,'accepted','{}','test')",
                [session.id],
            )
            .unwrap();
            conn.execute("INSERT INTO interaction_results
                (id,local_turn,native_thread,native_turn,item_id,body)
                VALUES('result',?1,'native-thread','gateway:claude:instruction','final','I can update the layout next.')",
                [prior]).unwrap();
            let latest = record("completed");
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES(?1,?2)",
                params![
                    format!("execution_root:{latest}"),
                    json!("later-instruction").to_string()
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO interaction_sources(id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                 VALUES('later-original',100,'telegram:100','later-original',100,7,?1,'2026-11-27')",
                [json!({"text":"Check the unrelated lighting."}).to_string()],
            ).unwrap();
            conn.execute(
                "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
                 VALUES('later-instruction','later-original',?1,2,'accepted','{}','test')",
                [session.id],
            ).unwrap();
            conn.execute(
                "INSERT INTO interaction_results(id,local_turn,native_thread,native_turn,item_id,body)
                 VALUES('later-result',?1,'native-thread','gateway:claude:later-instruction','final','The room is bright.')",
                [latest],
            ).unwrap();
            let researching = record("running");
            let found = owned_history_seed_on(&conn, researching, &body, false, Some("LAYOUT"))
                .unwrap()
                .unwrap();
            assert_eq!(found["exchanges"].as_array().unwrap().len(), 1);
            assert_eq!(found["exchanges"][0]["turn"], prior);
            assert_eq!(found["exchanges"][0]["human"], "Review the layout.");
            let cross_topic = owned_history_in_scope_on(
                &conn,
                0,
                Some((session.id, 100)),
                &body,
                false,
                Some("LAYOUT"),
            )
            .unwrap()
            .unwrap();
            assert_eq!(cross_topic, found);
            let other_owner = owned_history_in_scope_on(
                &conn,
                0,
                Some((session.id, 101)),
                &body,
                false,
                Some("LAYOUT"),
            )
            .unwrap()
            .unwrap();
            assert!(other_owner["exchanges"].as_array().unwrap().is_empty());
            let other_body = owned_history_in_scope_on(
                &conn,
                0,
                Some((session.id, 100)),
                &json!({"beingRef":"other","embodimentId":"claude"}),
                false,
                Some("LAYOUT"),
            )
            .unwrap()
            .unwrap();
            assert!(other_body["exchanges"].as_array().unwrap().is_empty());
            let reordered =
                owned_history_seed_on(&conn, researching, &body, false, Some("layout UPDATE"))
                    .unwrap()
                    .unwrap();
            assert_eq!(reordered, found);
            let partial =
                owned_history_seed_on(&conn, researching, &body, false, Some("layouts UPDATE"))
                    .unwrap()
                    .unwrap();
            assert_eq!(partial, json!({"exchanges":[]}));
            conn.execute_batch("SAVEPOINT paired_live_steers").unwrap();
            let search = |query: &str| {
                owned_history_seed_on(&conn, researching, &body, false, Some(query))
                    .unwrap()
                    .unwrap()
            };
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                 VALUES(41,?1,'handled','test','2026-11-27')",
                [
                    json!({"direct_human_text":true,"message":{"text":"Review the layout.",
                          "from":{"id":100},"chat":{"id":100},"message_thread_id":7}})
                    .to_string(),
                ],
            )
            .unwrap();
            conn.execute(
                "UPDATE interaction_sources SET update_id=41,event_id='41' WHERE id='original'",
                [],
            )
            .unwrap();
            conn.execute(
                "UPDATE interaction_instructions SET doc=?1 WHERE id='instruction'",
                [
                    json!({"local_turn":prior,"native_turn":"gateway:claude:instruction"})
                        .to_string(),
                ],
            )
            .unwrap();
            let followup = "Keep the north staircase.";
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                 VALUES(42,?1,'handled','test','2026-11-27')",
                [json!({"direct_human_text":true,"message":{"text":followup,
                          "from":{"id":100},"chat":{"id":100},"message_thread_id":7}})
                .to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO interaction_sources
                 (id,human_id,channel,event_id,origin_chat,origin_thread,update_id,doc,created_at)
                 VALUES('followup',100,'telegram:100','42',100,7,42,?1,'2026-11-27')",
                [json!({"text":followup}).to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
                 VALUES('followup-instruction','followup',?1,3,'accepted',?2,'test')",
                params![session.id, json!({"local_turn":prior,"native_turn":"gateway:claude:instruction"}).to_string()],
            ).unwrap();
            let found = search("north staircase");
            assert_eq!(found, search("LAYOUT"));
            assert_eq!(search("later paired"), json!({"exchanges":[]}));
            conn.execute("UPDATE incoming_updates SET payload_json=json_set(payload_json,'$.message.text','invalid') WHERE update_id=41", []).unwrap();
            assert_eq!(search("LAYOUT"), json!({"exchanges":[]}));
            conn.execute("UPDATE incoming_updates SET payload_json=json_set(payload_json,'$.message.text','Review the layout.') WHERE update_id=41", []).unwrap();
            assert_eq!(found, search("LAYOUT"));
            conn.execute("UPDATE interaction_instructions SET phase='uncertain' WHERE id='followup-instruction'", []).unwrap();
            assert_eq!(search("LAYOUT"), json!({"exchanges":[]}));
            conn.execute("UPDATE interaction_instructions SET phase='accepted' WHERE id='followup-instruction'", []).unwrap();
            conn.execute("UPDATE interaction_instructions SET doc=json_set(doc,'$.native_claude_resume_fenced',json('true')) WHERE id='instruction'", []).unwrap();
            assert_eq!(search("LAYOUT"), json!({"exchanges":[]}));
            conn.execute("UPDATE interaction_instructions SET doc=json_remove(doc,'$.native_claude_resume_fenced') WHERE id='instruction'", []).unwrap();
            assert_eq!(found["exchanges"][0]["turn"], prior);
            assert_eq!(
                found["exchanges"][0]["human"],
                format!(
                    "Review the layout.

[Later paired input from the same turn]
{followup}"
                )
            );
            conn.execute(
                "INSERT INTO interaction_session_authors(input_id,doc)
                 VALUES('followup',?1)",
                [json!({"kind":"session_result"}).to_string()],
            )
            .unwrap();
            assert_eq!(search("LAYOUT"), json!({"exchanges":[]}));
            conn.execute(
                "DELETE FROM interaction_session_authors WHERE input_id='followup'",
                [],
            )
            .unwrap();
            conn.execute(
                "UPDATE incoming_updates SET payload_json=json_set(payload_json,'$.message.message_thread_id',8)
                 WHERE update_id=42", [],
            ).unwrap();
            assert_eq!(search("LAYOUT"), json!({"exchanges":[]}));
            conn.execute(
                "UPDATE interaction_sources SET channel='conversation',event_id='web-followup',update_id=NULL WHERE id='followup'",
                [],
            ).unwrap();
            conn.execute(
                "INSERT INTO conversation_inputs
                 (id,human_id,session_id,native_thread,phase,doc,instance_id,created_at)
                 VALUES('web-followup',100,?1,'source-binding','answered',?2,'test','2026-11-27')",
                params![
                    session.id,
                    json!({"paired_actor":true,"text":followup}).to_string()
                ],
            )
            .unwrap();
            assert_eq!(search("north staircase")["exchanges"][0]["turn"], prior);
            conn.execute(
                "UPDATE conversation_inputs SET retired=1 WHERE id='web-followup'",
                [],
            )
            .unwrap();
            assert_eq!(search("LAYOUT"), json!({"exchanges":[]}));
            conn.execute_batch("ROLLBACK TO paired_live_steers; RELEASE paired_live_steers")
                .unwrap();
            conn.execute_batch("SAVEPOINT numbered_reference").unwrap();
            let native = Uuid::new_v4().to_string();
            conn.execute(
                "UPDATE turns SET native_thread_id=?1 WHERE id IN (?2,?3)",
                params![native, prior, latest],
            )
            .unwrap();
            conn.execute(
                "UPDATE interaction_results SET native_thread=?1,body='The Explorador v29 has two clips.' WHERE id='result'",
                [&native],
            ).unwrap();
            let question =
                "Contame qué clips dejamos listos en el Explorador v29 y qué quedó pendiente.";
            assert_eq!(
                numbered_history_references(question).next(),
                Some("Explorador v29")
            );
            assert!(
                numbered_history_references("Explorador v29.12345")
                    .next()
                    .is_none()
            );
            assert!(
                numbered_history_references("Explorador v29.1.2.3")
                    .next()
                    .is_none()
            );
            assert!(
                numbered_history_references(&format!("Explorador{}v29", " ".repeat(256)))
                    .next()
                    .is_none()
            );
            conn.execute("UPDATE interaction_results SET native_thread=?1,body='Explorador v290 has a different set of clips.' WHERE id='later-result'", [&native]).unwrap();
            assert_eq!(
                claude_history_for_input_on(&conn, researching, &body, question).unwrap(),
                Some(json!({"matchedReference":"Explorador v29","exchanges":[{
                    "turn":prior,"human":"Review the layout.",
                    "assistant":"The Explorador v29 has two clips.","harness":"claude","nativeThread":native}]}))
            );
            let longer = owned_history_seed_on(
                &conn,
                researching,
                &body,
                false,
                Some("clips Explorador v29"),
            )
            .unwrap()
            .unwrap();
            assert_eq!(longer["exchanges"].as_array().unwrap().len(), 1);
            assert_eq!(longer["exchanges"][0]["turn"], prior);
            conn.execute_batch("ROLLBACK TO numbered_reference; RELEASE numbered_reference")
                .unwrap();
            conn.execute(
                "INSERT INTO interaction_sources(id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                 VALUES('steered-original',100,'telegram:100','steered-original',100,7,?1,'2026-11-27')",
                [json!({"text":"Wait for review."}).to_string()],
            ).unwrap();
            conn.execute(
                "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
                 VALUES('steer','steered-original',?1,3,'accepted',?2,'test')",
                params![session.id,json!({"local_turn":prior,"native_turn":"gateway:claude:instruction"}).to_string()],
            ).unwrap();
            let ambiguous =
                owned_history_seed_on(&conn, researching, &body, false, Some("LAYOUT")).unwrap();
            assert_eq!(ambiguous, Some(json!({"exchanges":[]})));
            conn.execute("DELETE FROM interaction_instructions WHERE id='steer'", [])
                .unwrap();
            conn.execute(
                "DELETE FROM interaction_results WHERE id='later-result'",
                [],
            )
            .unwrap();
            (prior, researching)
        };
        assert_eq!(
            claude_history_seed_on(&store.conn.lock().unwrap(), current, &body).unwrap(),
            Some(
                json!({"turn":prior,"human":"Review the layout.","assistant":"I can update the layout next."})
            )
        );
        assert!(
            claude_history_seed_on(
                &store.conn.lock().unwrap(),
                current,
                &json!({"beingRef":"other","embodimentId":"claude"})
            )
            .unwrap()
            .is_none()
        );
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE interaction_sources SET origin_thread=8 WHERE id='original'",
                [],
            )
            .unwrap();
        }
        assert!(
            claude_history_seed_on(&store.conn.lock().unwrap(), current, &body)
                .unwrap()
                .is_none()
        );
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE interaction_sources SET channel='conversation' WHERE id='original'",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversation_inputs
                (id,human_id,session_id,native_thread,phase,doc,instance_id,created_at)
                VALUES('original',100,?1,'source-binding','answered',?2,'test','2026-11-27')",
                params![session.id, json!({"paired_actor":true}).to_string()],
            )
            .unwrap();
            assert!(
                claude_history_seed_on(&conn, current, &body)
                    .unwrap()
                    .is_some()
            );
            conn.execute(
                "UPDATE conversation_inputs SET retired=1 WHERE id='original'",
                [],
            )
            .unwrap();
            assert!(
                claude_history_seed_on(&conn, current, &body)
                    .unwrap()
                    .is_none()
            );
            // Restore only this synthetic row so the next assertion isolates the
            // target generation check from source retirement.
            conn.execute(
                "UPDATE conversation_inputs SET retired=0 WHERE id='original'",
                [],
            )
            .unwrap();
            conn.execute("UPDATE conversation_entry_generations SET generation='replacement' WHERE session_id=?1",
                         [session.id]).unwrap();
        }
        assert!(
            claude_history_seed_on(&store.conn.lock().unwrap(), current, &body)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn agy_continuation_stays_in_its_topic_workspace_generation_and_incarnation() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let topic = store
            .ensure_session(SessionKey::new(100, Some(7)), 100, &defaults)
            .unwrap();
        let other = store
            .ensure_session(SessionKey::new(100, Some(8)), 100, &defaults)
            .unwrap();
        let body = json!({"beingRef":"being","embodimentId":"body","incarnationId":"current"});
        let retired = json!({"beingRef":"being","embodimentId":"body","incarnationId":"retired"});
        let scope = acp_scope(Harness::Antigravity, "/workspace/topic", None).unwrap();
        let record = |session: i64, generation: &str, scope: Option<&str>, identity: &Value| {
            let native = Uuid::new_v4().to_string();
            let conn = store.conn.lock().unwrap();
            let local = conn.query_row(
                "INSERT INTO turns (session_id,from_user_id,prompt,status,started_at,native_thread_id,
                     execution_harness,execution_generation,execution_native_scope,execution_body)
                 VALUES (?1,100,'fixture','completed','2026-11-28',?2,'antigravity',?3,?4,?5) RETURNING id",
                params![session,&native,generation,scope,identity.to_string()], |r| r.get::<_, i64>(0),
            ).unwrap();
            (local, native)
        };
        let (requesting_turn, expected) = record(topic.id, "current", Some(&scope), &body);
        record(other.id, "current", Some(&scope), &body);
        record(topic.id, "previous", Some(&scope), &body);
        record(topic.id, "current", None, &body);
        record(topic.id, "current", Some(&scope), &retired);
        let (local, _) = record(topic.id, "current", None, &body);
        assert_eq!(
            store
                .routed_acp_session(local, Harness::Antigravity, &body, "/workspace/topic", None)
                .unwrap(),
            Some(expected.clone())
        );
        assert_eq!(
            store
                .routed_acp_session(local, Harness::Antigravity, &body, "/workspace/moved", None)
                .unwrap(),
            None
        );

        let generation = || -> String {
            store
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT generation FROM conversation_entry_generations WHERE session_id=?1",
                    [topic.id],
                    |row| row.get(0),
                )
                .unwrap()
        };
        let prior_generation = generation();
        let (_, prior) = record(topic.id, &prior_generation, Some(&scope), &body);
        assert!(
            !store
                .clear_idle_portable_conversation(topic.key, 200)
                .unwrap()
        );
        assert_eq!(generation(), prior_generation);
        assert!(
            store
                .clear_idle_portable_conversation(topic.key, 100)
                .unwrap()
        );
        let next_generation = generation();
        assert_ne!(next_generation, prior_generation);
        let (next_turn, next_native) = record(topic.id, &next_generation, None, &body);
        assert_eq!(
            store
                .routed_acp_session(
                    next_turn,
                    Harness::Antigravity,
                    &body,
                    "/workspace/topic",
                    None
                )
                .unwrap(),
            None
        );
        let (after_next, _) = record(topic.id, &next_generation, None, &body);
        {
            let conn = store.conn.lock().unwrap();
            assert!(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM turns WHERE session_id=?1 AND native_thread_id=?2)",
                params![topic.id, prior],
                |row| row.get::<_, bool>(0),
            ).unwrap());
            conn.execute(
                "UPDATE turns SET execution_native_scope=?2 WHERE id=?1",
                params![next_turn, &scope],
            )
            .unwrap();
        }
        assert_eq!(
            store
                .routed_acp_session(
                    after_next,
                    Harness::Antigravity,
                    &body,
                    "/workspace/topic",
                    None
                )
                .unwrap(),
            Some(next_native)
        );

        let conn = store.conn.lock().unwrap();
        conn.execute(
            "UPDATE conversation_entry_generations SET generation='current' WHERE session_id=?1",
            [topic.id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO interaction_sources
            (id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
            VALUES('original',100,'conversation','original',100,7,'{}','2026-11-28')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO interaction_instructions
            (id,input_id,session_id,sequence,phase,doc,instance_id)
            VALUES('parent','original',?1,1,'accepted',?2,'test')",
            params![topic.id, json!({"local_turn":requesting_turn}).to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO interaction_session_requests
            VALUES('call',100,100,7,'parent','helper','returned',?1)",
            [json!({"caller_native":expected,"return_instruction":"return"}).to_string()],
        )
        .unwrap();
        let mut input: Instruction = serde_json::from_value(json!({
            "id":"return","input_id":"result","human_id":100,"target_session":topic.id,
            "target":topic.key,"sequence":2,"relation":{"kind":"new"},"requests":[],
            "text":"result","origin":{"chat_id":100,"thread_id":7},"phase":"queued"
        }))
        .unwrap();
        let author = json!({"kind":"session_result","local_request":"call"});
        conn.execute(
            "UPDATE sessions SET force_fresh_thread=1 WHERE id=?1",
            [topic.id],
        )
        .unwrap();
        conn.execute(
            "UPDATE conversation_entry_generations SET generation='current' WHERE session_id=?1",
            [topic.id],
        )
        .unwrap();
        let selected = super::super::execution::binding_on(&conn, topic.key, 100)
            .unwrap()
            .unwrap()
            .execution;
        let mut parent = input.clone();
        parent.local_turn = Some(requesting_turn);
        parent.native_thread = Some(expected.clone());
        parent.target_execution = Some(crate::execution::ExecutionBinding {
            harness: Harness::Antigravity,
            native_session: None,
            body: Some(crate::interaction::MatrixDestination::Body {
                being_ref: "being".into(),
                embodiment_id: "body".into(),
            }),
            ..selected
        });
        input.target_execution = parent.target_execution.clone();
        let matches = |native, scope, body| {
            acp_return_matches_on(&conn, &input, &author, native, scope, body).unwrap()
        };
        assert!(!super::super::session_requests::current_bound_turn_on(&conn, &parent).unwrap());
        parent.native_input_accepted = true;
        assert!(super::super::session_requests::current_bound_turn_on(&conn, &parent).unwrap());
        assert!(matches(Some(&expected), &scope, &body));
        assert!(!matches(None, &scope, &body));
        assert!(!matches(Some("other"), &scope, &body));
        assert!(!matches(Some(&expected), &scope, &retired));
        let moved = acp_scope(Harness::Antigravity, "/workspace/moved", None).unwrap();
        assert!(!matches(Some(&expected), &moved, &body));
        conn.execute(
            "UPDATE conversation_entry_generations SET generation='new' WHERE session_id=?1",
            [topic.id],
        )
        .unwrap();
        assert!(!super::super::session_requests::current_bound_turn_on(&conn, &parent).unwrap());
        assert!(!matches(Some(&expected), &scope, &body));
    }

    #[test]
    fn a_failed_turn_left_accepted_never_shadows_the_last_completed_turn() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let body =
            serde_json::json!({"beingRef":"same","embodimentId":"same","incarnationId":"same"});
        let scope = "a".repeat(64);
        let record = |status: &str, scope: &str, native: Option<&str>| {
            let native = native
                .map(str::to_string)
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            let conn = store.conn.lock().unwrap();
            let local = conn.query_row(
                "INSERT INTO turns (session_id,from_user_id,prompt,status,started_at,native_thread_id,
                     execution_harness,execution_generation,execution_native_scope,execution_body)
                 VALUES (?1,100,'shadow test',?2,'2026-12-15',?3,'claude','same',?4,?5) RETURNING id",
                params![session.id, status, &native, scope, body.to_string()], |r| r.get::<_, i64>(0),
            ).unwrap();
            (local, native)
        };
        let instruction = |id: &str, turn: i64, phase: &str| {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO interaction_sources
                (id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                VALUES(?1,100,'conversation',?1,100,7,'{}','2026-12-15')",
                [id],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO interaction_instructions
                (id,input_id,session_id,sequence,phase,doc,instance_id)
                VALUES(?1,?1,?2,?3,?4,?5,'test')",
                params![
                    id,
                    session.id,
                    turn,
                    phase,
                    json!({"local_turn": turn}).to_string()
                ],
            )
            .unwrap();
            // Each is its turn's root, as Gateway binds every routed turn.
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES(?1,json_quote(?2))",
                params![format!("execution_root:{turn}"), id],
            )
            .unwrap();
        };
        let (done, native) = record("completed", &scope, None);
        instruction("done", done, "accepted");
        // The worker died after native acceptance: the turn failed, its
        // original stayed 'accepted' and recorded no boundary.
        let (stuck, _) = record("failed", &scope, Some(&native));
        instruction("stuck", stuck, "accepted");
        let (next, _) = record("running", "", None);
        let scopes = store
            .routed_claude_continuations(next, &body, false)
            .unwrap();
        assert_eq!(
            scopes.len(),
            1,
            "The completed turn of the same scope continues"
        );
        assert_eq!(scopes[0].session_id, native);
        assert_eq!(scopes[0].scope, scope);
        // Every later turn keeps resuming; the failure never sticks.
        let (again, _) = record("failed", &scope, Some(&native));
        instruction("again", again, "accepted");
        let (later, _) = record("running", "", None);
        let scopes = store
            .routed_claude_continuations(later, &body, false)
            .unwrap();
        assert_eq!(scopes.len(), 1);
        assert_eq!(scopes[0].session_id, native);
        let (refused, _) = record("failed", &scope, Some(&native));
        instruction("refused", refused, "rejected");
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_thread',?1)
                 WHERE id='refused'",
                [&native],
            )
            .unwrap();
        }
        let (resume, _) = record("running", "", None);
        let scopes = store
            .routed_claude_continuations(resume, &body, false)
            .unwrap();
        assert_eq!(scopes.len(), 1);
        assert_eq!(scopes[0].session_id, native);
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE interaction_instructions SET phase='uncertain' WHERE id='refused'",
                [],
            )
            .unwrap();
        }
        assert!(
            store
                .routed_claude_continuations(resume, &body, false)
                .unwrap()
                .is_empty()
        );
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE interaction_instructions SET phase='rejected' WHERE id='refused'",
                [],
            )
            .unwrap();
        }
        // A failed turn with no settled original at all still fences its
        // scope as before (only an exact boundary reopens it).
        record("failed", &scope, None);
        let (fenced, _) = record("running", "", None);
        assert!(
            store
                .routed_claude_continuations(fenced, &body, false)
                .unwrap()
                .is_empty()
        );
    }

    /// A correction that never reached the console's Enter ended its turn as
    /// uncertain, so the repair of the retired writer must free the session
    /// although the correction itself stays uncertain.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_retired_writer_with_an_unsent_correction_frees_its_session() {
        for accepted in [false, true] {
            let file = tempfile::NamedTempFile::new().unwrap();
            let defaults = super::super::tests::defaults();
            let store = Store::open(file.path(), &[100], &defaults).unwrap();
            let key = SessionKey::new(100, Some(7));
            let session = store.ensure_session(key, 100, &defaults).unwrap();
            let body = json!({"beingRef":"same","embodimentId":"same","incarnationId":"same"});
            let (scope, native) = ("a".repeat(64), Uuid::new_v4().to_string());
            let attempt = Uuid::new_v4();
            let ids = [Uuid::new_v4().to_string(), Uuid::new_v4().to_string()];
            let next = {
                let conn = store.conn.lock().unwrap();
                conn.execute(
                    "INSERT OR REPLACE INTO conversation_entry_generations(session_id,generation)
                     VALUES(?1,'same')",
                    [session.id],
                )
                .unwrap();
                let turn = |status: &str, native: Option<&str>| -> i64 {
                    conn.query_row(
                        "INSERT INTO turns (session_id,from_user_id,prompt,status,started_at,native_thread_id,
                             execution_harness,execution_generation,execution_native_scope,execution_body,resident_attempt)
                         VALUES (?1,100,'x',?2,'2026-12-17',?3,'claude','same',?4,?5,?6) RETURNING id",
                        params![session.id, status, native, native.map(|_| &scope), body.to_string(),
                            native.map(|_| attempt.to_string())],
                        |r| r.get(0),
                    )
                    .unwrap()
                };
                turn("completed", Some(&native));
                let cut = turn("failed", Some(&native));
                conn.execute(
                    "INSERT INTO bot_state(key,value) VALUES(?1,json_quote(?2))",
                    params![format!("execution_root:{cut}"), ids[0]],
                )
                .unwrap();
                for (sequence, id) in ids.iter().enumerate() {
                    conn.execute(
                        "INSERT INTO interaction_sources
                        (id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                        VALUES(?1,100,'conversation',?1,100,7,'{}','2026-12-17')",
                        [id],
                    )
                    .unwrap();
                    conn.execute(
                        "INSERT INTO interaction_instructions
                        (id,input_id,session_id,sequence,phase,doc,instance_id)
                        VALUES(?1,?1,?2,?3,'uncertain',?4,'test')",
                        params![
                            id,
                            session.id,
                            sequence,
                            json!({
                                "id":id,"input_id":id,"human_id":100,"target_session":session.id,
                                "target":{"chat_id":100,"thread_id":7},
                                "origin":{"chat_id":100,"thread_id":7,"message_id":null},
                                "sequence":sequence,"relation":{"kind":"new"},"requests":[],
                                "text":"x","phase":"uncertain","local_turn":cut,
                                "native_thread":native,"native_turn":null,
                                "native_input_accepted":accepted && sequence == 0,
                            })
                            .to_string()
                        ],
                    )
                    .unwrap();
                }
                turn("running", None)
            };
            let resumed = || {
                store
                    .routed_claude_continuations(next, &body, false)
                    .unwrap()
                    .into_iter()
                    .map(|c| c.session_id)
                    .collect::<Vec<_>>()
            };
            assert!(resumed().is_empty(), "an unproved writer keeps its fence");
            store
                .conn
                .lock()
                .unwrap()
                .execute("UPDATE turns SET status='queued' WHERE id=?1", [next])
                .unwrap();
            let (root, pending, _, _, seen) = store
                .pending_claude_resume_boundary(session.id, 100)
                .unwrap()
                .expect("the repair finds the retired root");
            assert_eq!((&root, pending, seen), (&ids[0], attempt, accepted));
            let input = store.interaction_instruction(&root, 100).unwrap().unwrap();
            let boundary = if accepted {
                "native_claude_sdk_abort_observed"
            } else {
                "native_claude_collector_abort_boundary"
            };
            store
                .reconcile_retired_claude(
                    &input,
                    input.local_turn.unwrap(),
                    attempt,
                    &native,
                    &scope,
                    boundary,
                )
                .unwrap();
            assert_eq!(resumed(), [native.as_str()]);
            let correction = store.interaction_instruction(&ids[1], 100).unwrap();
            assert_eq!(correction.unwrap().phase, Phase::Uncertain);
        }
    }

    /// Eko topic 69921, 2026-12-18: a correction whose lost answer was
    /// recovered as accepted after its turn failed hid that turn from the
    /// candidates although its root had a boundary. Only the root decides.
    #[test]
    fn an_accepted_correction_never_hides_a_failed_turn_with_a_root_boundary() {
        for root_accepted in [false, true] {
            let file = tempfile::NamedTempFile::new().unwrap();
            let defaults = super::super::tests::defaults();
            let store = Store::open(file.path(), &[100], &defaults).unwrap();
            let key = SessionKey::new(100, Some(7));
            let session = store.ensure_session(key, 100, &defaults).unwrap();
            let body = json!({"beingRef":"same","embodimentId":"same","incarnationId":"same"});
            let scope = "a".repeat(64);
            let (earlier, cut_native) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
            let (root, correction) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT OR REPLACE INTO conversation_entry_generations(session_id,generation)
                 VALUES(?1,'same')",
                [session.id],
            )
            .unwrap();
            let turn = |status: &str, native: Option<&str>| -> i64 {
                conn.query_row(
                    "INSERT INTO turns (session_id,from_user_id,prompt,status,started_at,native_thread_id,
                         execution_harness,execution_generation,execution_native_scope,execution_body)
                     VALUES (?1,100,'x',?2,'2026-12-18',?3,'claude','same',?4,?5) RETURNING id",
                    params![session.id, status, native, native.map(|_| &scope), body.to_string()],
                    |r| r.get(0),
                )
                .unwrap()
            };
            turn("completed", Some(&earlier));
            let cut = turn("failed", Some(&cut_native));
            conn.execute(
                "INSERT INTO bot_state(key,value) VALUES(?1,json_quote(?2))",
                params![format!("execution_root:{cut}"), root],
            )
            .unwrap();
            let boundary = json!({"native":cut_native,"turn":cut});
            for (sequence, id, phase) in [
                (
                    0,
                    &root,
                    if root_accepted {
                        "accepted"
                    } else {
                        "uncertain"
                    },
                ),
                (1, &correction, "accepted"),
            ] {
                conn.execute(
                    "INSERT INTO interaction_sources
                    (id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                    VALUES(?1,100,'conversation',?1,100,7,'{}','2026-12-18')",
                    [id],
                )
                .unwrap();
                let mut doc = json!({
                    "id":id,"input_id":id,"human_id":100,"target_session":session.id,
                    "target":{"chat_id":100,"thread_id":7},
                    "origin":{"chat_id":100,"thread_id":7,"message_id":null},
                    "sequence":sequence,"relation":{"kind":"new"},"requests":[],
                    "text":"x","phase":phase,"local_turn":cut,"native_thread":cut_native,
                    "native_turn":format!("gateway:claude:{root}"),
                });
                if sequence == 0 && !root_accepted {
                    doc["native_input_accepted"] = json!(true);
                    doc["native_turn"] = Value::Null;
                    doc["native_claude_sdk_abort_observed"] = boundary.clone();
                }
                conn.execute(
                    "INSERT INTO interaction_instructions
                    (id,input_id,session_id,sequence,phase,doc,instance_id)
                    VALUES(?1,?1,?2,?3,?4,?5,'test')",
                    params![id, session.id, sequence, phase, doc.to_string()],
                )
                .unwrap();
            }
            let next = turn("running", None);
            drop(conn);
            let resumed: Vec<_> = store
                .routed_claude_continuations(next, &body, false)
                .unwrap()
                .into_iter()
                .map(|c| c.session_id)
                .collect();
            // A root still accepted with no outcome has no boundary of its own:
            // the failed turn is no candidate and the earlier session is.
            let expected = if root_accepted { &earlier } else { &cut_native };
            assert_eq!(
                resumed,
                [expected.as_str()],
                "root accepted: {root_accepted}"
            );
        }
    }

    #[test]
    fn claude_continuations_keep_each_exact_scope_and_fence_uncertain_work() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let body = serde_json::json!({"beingRef":"same", "embodimentId":"same", "incarnationId":"same","manifestHash":"selected"});
        let prior_body = serde_json::json!({"beingRef":"same", "embodimentId":"same", "incarnationId":"same","manifestHash":"other"});
        let first = "a".repeat(64);
        let second = "b".repeat(64);
        let third = "c".repeat(64);
        let record = |status: &str, scope: &str, identity: &Value| {
            let native = Uuid::new_v4().to_string();
            let conn = store.conn.lock().unwrap();
            let local = conn.query_row(
                "INSERT INTO turns (session_id,from_user_id,prompt,status,started_at,native_thread_id,
                     execution_harness,execution_generation,execution_native_scope,execution_body)
                 VALUES (?1,100,'scope test',?2,'2026-11-26',?3,'claude','same',?4,?5) RETURNING id",
                params![session.id,status,&native,scope,identity.to_string()], |r| r.get::<_, i64>(0),
            ).unwrap();
            (local, native)
        };
        let (_, one) = record("completed", &first, &body);
        record("completed", &second, &body);
        record("completed", &third, &body);
        record("failed", &third, &body);
        let (_, from_previous_manifest) = record("completed", &second, &prior_body);
        let other_incarnation = serde_json::json!({
            "beingRef":"same","embodimentId":"same","incarnationId":"retired","manifestHash":"selected"
        });
        record("completed", &second, &other_incarnation);
        let (local, _) = record("running", "", &body);
        let scopes = store
            .routed_claude_continuations(local, &body, false)
            .unwrap();
        assert_eq!(
            scopes
                .iter()
                .map(|c| c.session_id.as_str())
                .collect::<Vec<_>>(),
            vec![from_previous_manifest.as_str(), one.as_str()]
        );
        let (_, unfinished) = record("failed", &first, &body);
        let (next, _) = record("running", "", &body);
        let scopes = store
            .routed_claude_continuations(next, &body, false)
            .unwrap();
        assert_eq!(scopes.len(), 1);
        assert_eq!(scopes[0].session_id, from_previous_manifest);
        assert_eq!(
            store
                .routed_claude_continuations(next, &body, true)
                .unwrap()[0]
                .session_id,
            unfinished
        );
        let (completed, fenced_native) = record("completed", &second, &body);
        let (interrupted, confirmed_native) = record("failed", &first, &body);
        {
            let conn = store.conn.lock().unwrap();
            for (source, turn, phase, doc) in [
                (
                    "partial",
                    completed,
                    "accepted",
                    json!({"native_claude_resume_fenced":true}),
                ),
                (
                    "confirmed",
                    interrupted,
                    "cancelled",
                    json!({"native_interrupt_confirmed":true,"native_thread":confirmed_native}),
                ),
            ] {
                conn.execute(
                    "INSERT INTO interaction_sources
                    (id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                    VALUES(?1,100,'conversation',?1,100,7,'{}','2026-11-28')",
                    [source],
                )
                .unwrap();
                let mut doc = doc;
                doc["local_turn"] = json!(turn);
                conn.execute(
                    "INSERT INTO interaction_instructions
                    (id,input_id,session_id,sequence,phase,doc,instance_id)
                    VALUES(?1,?1,?2,?3,?4,?5,'test')",
                    params![source, session.id, turn, phase, doc.to_string()],
                )
                .unwrap();
            }
        }
        let (status_check, _) = record("completed", &second, &body);
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET native_thread_id=?1 WHERE id=?2",
                params![fenced_native, status_check],
            )
            .unwrap();
        let (following, _) = record("running", "", &body);
        let scopes = store
            .routed_claude_continuations(following, &body, false)
            .unwrap();
        assert_eq!(scopes.len(), 1);
        assert_eq!(scopes[0].session_id, confirmed_native);

        let (cut, quota_native) = record("failed", &first, &body);
        let (following, _) = record("running", "", &body);
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO interaction_sources
                (id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                VALUES('quota',100,'conversation','quota',100,7,'{}','2026-11-28')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO interaction_instructions
                (id,input_id,session_id,sequence,phase,doc,instance_id)
                VALUES('quota','quota',?1,?2,'uncertain',?3,'test')",
                params![
                    session.id,
                    cut,
                    json!({"local_turn":cut,"subscription_limit":{"window":"seven_day"}})
                        .to_string()
                ],
            )
            .unwrap();
        }
        {
            // The root records the terminal boundary. A sibling steer can
            // remain uncertain without treating it as accepted or replayable.
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO interaction_sources
                (id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                VALUES('steer',100,'conversation','steer',100,7,'{}','2026-11-28')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO interaction_instructions
                (id,input_id,session_id,sequence,phase,doc,instance_id)
                VALUES('steer','steer',?1,?2,'uncertain',?3,'test')",
                params![
                    session.id,
                    following + 1,
                    json!({"local_turn":cut}).to_string()
                ],
            )
            .unwrap();
        }
        for (receipt, receipt_turn, expected) in [
            (None, cut, false),
            (Some("other-native"), cut, false),
            (Some(quota_native.as_str()), cut - 1, false),
            (Some(quota_native.as_str()), cut, true),
        ] {
            store.conn.lock().unwrap().execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_claude_quota_resume_observed',json_object('native',?1,'turn',?2)) WHERE id='quota'",
                params![receipt, receipt_turn],
            ).unwrap();
            let candidates = store
                .routed_claude_continuations(following, &body, false)
                .unwrap();
            assert_eq!(
                candidates
                    .iter()
                    .any(|candidate| candidate.session_id == quota_native),
                expected
            );
        }
        assert_eq!(
            store
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT phase FROM interaction_instructions WHERE id='quota'",
                    [],
                    |row| row.get::<_, String>(0)
                )
                .unwrap(),
            "uncertain"
        );

        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE interaction_instructions SET phase='rejected' WHERE id='quota'",
                [],
            )
            .unwrap();
        assert!(
            store
                .routed_claude_continuations(following, &body, false)
                .unwrap()
                .iter()
                .any(|candidate| candidate.session_id == quota_native)
        );

        record("failed", "resume_unavailable", &body);
        let (next, _) = record("running", "", &body);
        assert!(
            store
                .routed_claude_continuations(next, &body, false)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn later_completion_supersedes_uncertain_fence_and_stale_quota_boundary() {
        // #1302: a stale quota-boundary scope must not be offered ahead of the
        // scope that later completed a turn in the same native session.
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let body = serde_json::json!({"beingRef":"same","embodimentId":"same","incarnationId":"same","manifestHash":"selected"});
        let native = Uuid::new_v4().to_string();
        let old_scope = "b".repeat(64);
        let current_scope = "3".repeat(64);
        let record = |status: &str, scope: &str, native: &str| {
            store.conn.lock().unwrap().query_row(
                "INSERT INTO turns (session_id,from_user_id,prompt,status,started_at,native_thread_id,
                     execution_harness,execution_generation,execution_native_scope,execution_body)
                 VALUES (?1,100,'scope test',?2,'2026-12-03',?3,'claude','same',?4,?5) RETURNING id",
                params![session.id, status, native, scope, body.to_string()], |r| r.get::<_, i64>(0),
            ).unwrap()
        };
        let instruction = |id: &str, turn: i64, phase: &str, doc: Value| {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO interaction_sources
                (id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
                VALUES(?1,100,'conversation',?1,100,7,'{}','2026-12-03')",
                [id],
            )
            .unwrap();
            let mut doc = doc;
            doc["local_turn"] = json!(turn);
            conn.execute(
                "INSERT INTO interaction_instructions
                (id,input_id,session_id,sequence,phase,doc,instance_id)
                VALUES(?1,?1,?2,?3,?4,?5,'test')",
                params![id, session.id, turn, phase, doc.to_string()],
            )
            .unwrap();
        };
        record("completed", &old_scope, &native);
        let cut = record("failed", &old_scope, &native);
        instruction(
            "quota",
            cut,
            "uncertain",
            json!({"subscription_limit":{"window":"five_hour"},
                   "native_claude_quota_resume_observed":{"native":native,"turn":cut}}),
        );
        for id in ["u1", "u2", "u3"] {
            let failed = record("failed", &current_scope, &native);
            instruction(id, failed, "uncertain", json!({}));
        }
        // Before the current scope settles, its uncertain turns still fence it.
        let probe = record("running", "", &native);
        let fenced = store
            .routed_claude_continuations(probe, &body, false)
            .unwrap();
        assert!(fenced.iter().all(|c| c.scope != current_scope));
        store
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM turns WHERE id=?1", [probe])
            .unwrap();

        record("completed", &current_scope, &native);
        let local = record("running", "", &native);
        let offered = store
            .routed_claude_continuations(local, &body, false)
            .unwrap();
        assert_eq!(offered.len(), 1, "{offered:?}");
        assert_eq!(offered[0].session_id, native);
        assert_eq!(offered[0].scope, current_scope);
        assert!(!offered[0].quota_boundary);
        assert!(offered.iter().all(|c| c.scope != old_scope));
        // The retained uncertain inputs stay retained and visible; nothing is replayed.
        let uncertain: i64 = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM interaction_instructions WHERE phase='uncertain'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(uncertain, 4);
    }
}
