//! A secondary topic projection never admits input or controls native execution.
use super::unsent_messages::{DEBT, NOTICE_WAITS};
use super::*;
use serde_json::json;

// One predicate for control publication, actual-send validation and client reads.
const CONTROL_NOTICE_SCOPE: &str = r#"(
    (p.kind='control' AND s.force_fresh_thread=0 AND EXISTS(
        SELECT 1 FROM interaction_goal_controls g
        WHERE g.id=json_extract(CASE WHEN p.kind='control' AND json_valid(p.source) THEN p.source ELSE '[]' END,'$[0]')
        AND g.human_id=p.human_id AND g.target_chat=s.chat_id AND g.target_topic=s.thread_id
        AND json_extract(g.doc,'$.actor.local')=p.local_turn
        AND json_extract(g.doc,'$.target_binding[1]')=s.id
        AND json_extract(g.doc,'$.target_binding[2]')=s.codex_thread_id
    )) OR (p.kind='task_control' AND s.force_fresh_thread=0 AND EXISTS(
        SELECT 1 FROM human_interactions h
        WHERE h.id=json_extract(CASE WHEN p.kind='task_control' AND json_valid(p.source) THEN p.source ELSE '[]' END,'$[0]')
        AND h.kind='task' AND h.state='cancelled' AND h.requester=p.human_id
        AND h.session_id=s.id AND h.local_turn=p.local_turn AND h.native_thread=s.codex_thread_id
        AND json_type(h.payload_json,'$.source.agentWithdrawal.actor')='object'
        AND (json_extract(h.payload_json,'$.source.agentWithdrawal.actor.session.chat_id')!=s.chat_id
            OR json_extract(h.payload_json,'$.source.agentWithdrawal.actor.session.thread_id')!=s.thread_id)
    ))
)"#;

const ENTRY_INPUT_SCOPE: &str = r#"(p.kind='entry_input' AND s.force_fresh_thread=0
    AND EXISTS(SELECT 1 FROM conversation_inputs c WHERE c.id=p.source
        AND c.session_id=p.session_id AND c.human_id=p.human_id
        AND c.native_thread=s.codex_thread_id
        AND (c.local_turn=p.local_turn OR EXISTS(SELECT 1 FROM interaction_instructions i
            JOIN interaction_sources x ON x.id=i.input_id WHERE json_extract(i.doc,'$.local_turn')=p.local_turn
            AND x.human_id=p.human_id AND x.channel='conversation' AND x.event_id=c.id))))"#;

// A Claude-served general's own exchange (a human original or an attributed
// delivery and its reply) is visible once its completed turn settled it.
const PORTABLE_GENERAL_SCOPE: &str = r#"(p.kind IN ('portable_general_original','portable_general_exchange')
    AND t.status='completed' AND t.execution_harness<>'codex' AND s.id=t.session_id AND s.force_fresh_thread=0
    AND (EXISTS(SELECT 1 FROM conversation_inputs c WHERE c.id=p.source AND c.local_turn=t.id
            AND c.session_id=s.id AND c.human_id=p.human_id AND c.retired=0 AND c.phase='claude_replied')
      OR EXISTS(SELECT 1 FROM general_deliveries d WHERE d.id=p.source AND d.local_turn=t.id
            AND d.session_id=s.id AND d.human_id=p.human_id AND d.phase='delivered')))"#;

// A progress echo is visible only through the original web return binding.
const ENTRY_PROGRESS_SCOPE: &str = r#"(p.kind='entry_progress' AND s.force_fresh_thread=0
    AND EXISTS(SELECT 1 FROM interaction_native_messages m
        JOIN conversation_inputs c ON c.id=m.presentation_input AND c.human_id=p.human_id
        JOIN sessions w ON w.id=t.session_id AND w.creator_user_id=p.human_id
        WHERE m.local_turn=p.local_turn AND m.phase='commentary'
        AND p.source=json_array(m.native_thread,m.native_turn,m.item_id)
        AND c.session_id=p.session_id AND c.native_thread=s.codex_thread_id
        AND w.codex_thread_id=m.native_thread AND w.force_fresh_thread=0))"#;

const REPORT_PARENT_SCOPE: &str = r#"((src.channel='conversation' AND EXISTS(SELECT 1 FROM conversation_inputs original
            WHERE original.id=src.event_id AND original.human_id=call.human_id
              AND original.retired=0 AND json_extract(original.doc,'$.paired_actor')=1))
          OR (src.channel LIKE 'telegram:%' AND EXISTS(
            SELECT 1 FROM incoming_updates original
            JOIN bot_state captured ON captured.key='stop_input_epoch:'||original.update_id
            JOIN bot_state bot ON bot.key='telegram_identity'
            LEFT JOIN bot_state current ON current.key='stop_admission_epoch:'||call.human_id
            JOIN turns caller_turn ON caller_turn.id=json_extract(parent.doc,'$.local_turn')
              AND caller_turn.session_id=parent.session_id AND caller_turn.from_user_id=call.human_id
            JOIN sessions caller ON caller.id=caller_turn.session_id AND caller.creator_user_id=call.human_id
              AND caller.chat_id=call.caller_chat AND caller.thread_id=call.caller_topic
            JOIN conversation_entry_generations caller_generation ON caller_generation.session_id=caller.id
            WHERE original.update_id=src.update_id AND src.event_id=cast(original.update_id AS TEXT)
              AND src.channel='telegram:'||json_extract(bot.value,'$.id')
              AND captured.value=json_extract(call.doc,'$.epoch')
              AND captured.value=coalesce(current.value,'initial')
              AND caller_turn.execution_generation=caller_generation.generation
              AND caller_turn.native_thread_id=json_extract(call.doc,'$.caller_native')
              AND caller_turn.native_thread_id=json_extract(parent.doc,'$.native_thread')
              AND ((parent.phase='accepted' AND caller_turn.status IN ('running','completed'))
                OR (parent.phase='submitting' AND caller_turn.status='running' AND original.status='handled'
                  AND parent.id=json_extract(call.doc,'$.caller_turn')))
          )))"#;

// Selected portable reports belong to the exact completed topic turn and result.
const PORTABLE_REPORT_SCOPE: &str = r#"(p.kind IN ('portable_report','portable_report_request') AND t.status='completed'
    AND t.session_id=s.id
    AND EXISTS(SELECT 1 FROM conversation_entry_generations g
      WHERE g.session_id=s.id AND g.generation=t.execution_generation)
    AND EXISTS(SELECT 1 FROM interaction_results r JOIN interaction_instructions i
      ON r.local_turn=json_extract(i.doc,'$.local_turn') AND r.native_turn=json_extract(i.doc,'$.native_turn')
      JOIN interaction_session_requests call ON call.target_instruction=i.id
      JOIN interaction_instructions parent ON parent.id=call.parent_instruction
      JOIN interaction_sources src ON src.id=parent.input_id AND src.human_id=call.human_id
      WHERE r.id=p.source AND r.local_turn=p.local_turn AND r.native_thread=t.native_thread_id
        AND i.session_id=s.id AND i.phase='accepted'
        AND call.human_id=p.human_id AND json_extract(call.doc,'$.report_to_topic')=1
        AND call.phase IN ('requested','returned')
        AND {REPORT_PARENT_SCOPE}))"#;

const REPORT_PARENT_CURRENT: &str = r#"NOT EXISTS (SELECT 1 FROM interaction_request_links old
        JOIN interaction_request_links newer ON newer.request_id=old.request_id
        JOIN interaction_instructions i ON i.id=newer.instruction_id
        JOIN interaction_sources x ON x.id=i.input_id
        JOIN original_ingress_order ingress ON ingress.event_id=x.event_id
          AND ingress.channel=CASE WHEN x.update_id IS NOT NULL THEN 'telegram' ELSE 'conversation' END
        WHERE old.instruction_id=parent.id AND ingress.id>original.id AND x.human_id=p.human_id
          AND i.phase NOT IN ('cancelled','rejected') AND json_extract(i.doc,'$.relation.kind')='amends'
          AND NOT EXISTS (SELECT 1 FROM interaction_session_authors a WHERE a.input_id=x.id))"#;

// Web reads are independent of Telegram delivery, but must apply the same
// retained permission and correction fences before disclosing a request.
const REPORT_REQUEST_CURRENT: &str = r#"EXISTS (
    SELECT 1 FROM interaction_deliveries d
    JOIN interaction_session_requests call ON call.target_instruction=d.request_id
    JOIN interaction_instructions parent ON parent.id=call.parent_instruction
    JOIN interaction_sources root ON root.id=parent.input_id
    JOIN original_ingress_order original ON original.event_id=root.event_id
      AND original.channel=CASE WHEN root.update_id IS NOT NULL THEN 'telegram' ELSE 'conversation' END
    WHERE d.result_id=p.source AND d.human_id=p.human_id AND call.human_id=p.human_id
      AND json_extract(call.doc,'$.report_to_topic')=1 AND call.phase IN ('requested','returned')
      AND json_extract(d.doc,'$.declared')=1 AND json_extract(d.doc,'$.completed')=1
      AND NOT EXISTS (
        SELECT 1 FROM json_each(coalesce(json_extract(d.doc,'$.request_ids'),json_array(d.request_id))) needed
        WHERE NOT EXISTS (SELECT 1 FROM interaction_request_links l
          JOIN interaction_instructions i ON i.id=l.instruction_id
          WHERE l.request_id=needed.value AND i.phase NOT IN ('cancelled','rejected'))
        OR EXISTS (SELECT 1 FROM interaction_request_links l
          JOIN interaction_instructions i ON i.id=l.instruction_id
          WHERE l.request_id=needed.value AND i.phase NOT IN ('cancelled','rejected')
          AND (i.phase<>'accepted' OR NOT EXISTS (SELECT 1 FROM json_each(d.doc,'$.covered') c WHERE c.value=i.id)))
      )
      AND {REPORT_PARENT_CURRENT}
  )"#;

// A visible handoff is announced in the caller topic and, for a Codex-served
// destination, in the destination topic: the request with its state at
// admission, the start of its native turn, and the canonical completed result
// or a terminal non-success state. Portable destinations already show the
// request and result through their own report, so only the caller side and
// non-success states are added there. Native progress stays private. Each
// notice revalidates the retained request, both owners, the admission
// generation and withdrawal before any send.
const CODEX_HANDOFF_SCOPE: &str = r#"(p.kind IN ('handoff_request','handoff_running','handoff_result','handoff_outcome')
    AND EXISTS(SELECT 1 FROM interaction_session_requests call
      JOIN sessions caller ON caller.chat_id=call.caller_chat AND caller.thread_id=call.caller_topic
        AND caller.creator_user_id=call.human_id
      JOIN interaction_instructions i ON i.id=call.target_instruction
      JOIN sessions target ON target.id=i.session_id AND target.creator_user_id=call.human_id
        AND target.chat_id=caller.chat_id
      LEFT JOIN bot_state epoch ON epoch.key='stop_admission_epoch:'||call.human_id
      WHERE call.id=CASE WHEN p.kind='handoff_outcome'
          THEN substr(p.source,1,instr(p.source,':')-1) ELSE p.source END
        AND call.human_id=p.human_id AND caller.id<>target.id
        AND s.id IN (caller.id,target.id)
        AND json_extract(call.doc,'$.report_to_topic')=1
        AND json_extract(call.doc,'$.epoch')=coalesce(epoch.value,'initial')
        AND call.phase IN ('requested','returned')
        AND (p.kind<>'handoff_result' OR call.phase='returned')
        AND (p.kind<>'handoff_outcome' OR (
          coalesce(json_extract(call.doc,'$.hold.phase'),'')<>'held'
          AND NOT (p.source=call.id||':uncertain'
            AND i.phase='accepted' AND json_type(i.doc,'$.native_handoff_receipt') IS NOT NULL)
          AND (i.phase IN ('rejected','uncertain','cancelled') OR (i.phase='accepted'
            AND EXISTS(SELECT 1 FROM turns ft WHERE ft.id=json_extract(i.doc,'$.local_turn')
              AND ft.status NOT IN ('running','completed'))))
          AND NOT EXISTS(SELECT 1 FROM topic_publications done
            WHERE done.kind='handoff_result' AND done.source=call.id AND done.session_id=p.session_id)))
        AND NOT EXISTS(SELECT 1 FROM interaction_session_withdrawals w
          WHERE w.parent_instruction=call.parent_instruction)))"#;

// A preliminary answer always belongs in the receiving topic. An opted-in
// handoff also sends a copy to its retained originating topic.
const HANDOFF_ACK_SCOPE: &str = r#"(p.kind='handoff_acknowledgement'
    AND EXISTS(SELECT 1 FROM interaction_handoff_acknowledgements a
      JOIN interaction_session_requests call ON call.target_instruction=a.instruction
      JOIN interaction_instructions i ON i.id=a.instruction
      JOIN sessions target ON target.id=i.session_id AND target.creator_user_id=call.human_id
      JOIN conversation_entry_generations g ON g.session_id=target.id
      LEFT JOIN bot_state epoch ON epoch.key='stop_admission_epoch:'||call.human_id
      WHERE call.id=p.source AND call.human_id=p.human_id
        AND a.phase='answered' AND a.local_turn=t.id AND t.session_id=target.id
        AND t.status='completed' AND t.native_thread_id=a.native_session
        AND t.execution_generation=g.generation AND target.chat_id=call.caller_chat
        AND EXISTS(SELECT 1 FROM interaction_handoff_acknowledgement_audience audience
          JOIN conversation_entry_generations destination ON destination.session_id=s.id
          WHERE audience.publication=p.id AND audience.generation=destination.generation)
        AND (s.id=target.id OR (json_extract(call.doc,'$.report_to_topic')=1
          AND s.chat_id=call.caller_chat AND s.thread_id=call.caller_topic))
        AND json_extract(call.doc,'$.epoch')=coalesce(epoch.value,'initial')
        AND call.phase IN ('requested','returned')
        AND NOT EXISTS(SELECT 1 FROM interaction_session_withdrawals w
          WHERE w.parent_instruction=call.parent_instruction)))"#;

#[cfg(test)]
pub(super) fn handoff_acknowledgement_on(
    conn: &Connection,
    input: &crate::interaction::Instruction,
    local: i64,
    wait_for_telegram: bool,
) -> Result<()> {
    conn.execute(
        &format!(
            "INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
             SELECT a.local_turn,s.id,call.human_id,'handoff_acknowledgement',call.id,
               CASE WHEN s.id=target.id THEN '← Response to request from '||{CALLER_LABEL}
                 ELSE '→ Response from '||{TARGET_LABEL} END
               ||char(10)||char(10)||a.message
               ||CASE WHEN a.question IS NULL THEN '' ELSE char(10)||char(10)||a.question END,
               'ready',''
             FROM interaction_handoff_acknowledgements a
             JOIN interaction_session_requests call ON call.target_instruction=a.instruction
             JOIN sessions caller ON caller.chat_id=call.caller_chat AND caller.thread_id=call.caller_topic
               AND caller.creator_user_id=call.human_id
             JOIN sessions target ON target.id=?4 AND target.creator_user_id=call.human_id
               AND target.chat_id=caller.chat_id
             JOIN sessions s ON s.id=target.id OR
               (s.id=caller.id AND json_extract(call.doc,'$.report_to_topic')=1)
             WHERE a.instruction=?1 AND call.human_id=?2 AND a.local_turn=?3 AND a.phase='answered'
             ORDER BY s.id<>target.id"
        ),
        params![input.id, input.human_id, local, input.target_session],
    )?;
    conn.execute(
        "INSERT INTO interaction_handoff_acknowledgement_audience(publication,generation,wait_for_telegram)
         SELECT p.id,g.generation,?4 FROM topic_publications p
         JOIN interaction_session_requests call ON call.id=p.source
         JOIN conversation_entry_generations g ON g.session_id=p.session_id
         WHERE p.kind='handoff_acknowledgement' AND call.target_instruction=?1
           AND p.human_id=?2 AND p.local_turn=?3
         ON CONFLICT(publication) DO NOTHING",
        params![input.id, input.human_id, local, wait_for_telegram],
    )?;
    Ok(())
}

// Shared selection for the handoff notices of one retained request.
const CODEX_HANDOFF_ROWS: &str = "FROM interaction_session_requests call
    JOIN sessions caller ON caller.chat_id=call.caller_chat AND caller.thread_id=call.caller_topic
      AND caller.creator_user_id=call.human_id
    JOIN interaction_instructions i ON i.id=call.target_instruction
    JOIN interaction_sources src ON src.id=i.input_id AND src.channel='local-session'
      AND src.human_id=call.human_id
    JOIN sessions target ON target.id=i.session_id AND target.creator_user_id=call.human_id
      AND target.chat_id=caller.chat_id
    JOIN users u ON u.tg_user_id=call.human_id AND u.allowed=1
    JOIN sessions s ON s.id IN (caller.id,target.id)
    WHERE call.id=?1 AND caller.id<>target.id AND json_extract(call.doc,'$.report_to_topic')=1";

const PARENT_TURN_JOIN: &str =
    "JOIN interaction_instructions parent ON parent.id=call.parent_instruction
             JOIN turns parent_turn ON parent_turn.id=json_extract(parent.doc,'$.local_turn')
               AND parent_turn.from_user_id=call.human_id
             JOIN sessions s ON";

const CALLER_LABEL: &str =
    "'#'||coalesce(nullif(trim(caller.session_title),''),'t'||caller.thread_id)";
const TARGET_LABEL: &str =
    "'#'||coalesce(nullif(trim(target.session_title),''),'t'||target.thread_id)";

/// Announce an admitted visible handoff in the caller topic and, when the
/// destination has no portable report of its own, in the destination topic.
pub(super) fn handoff_admitted_on(
    conn: &Connection,
    call: &super::session_requests::SessionRequest,
    destination: bool,
) -> Result<()> {
    let state = if call.hold.is_some() {
        "held until its start condition"
    } else {
        "queued"
    };
    conn.execute(
        &format!(
            "INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
             SELECT parent_turn.id,s.id,call.human_id,'handoff_request',call.id,
               CASE WHEN s.id=caller.id THEN '→ Request to '||{TARGET_LABEL}
                 ELSE '← Request from '||{CALLER_LABEL} END
               ||' · '||?2||char(10)||char(10)||json_extract(src.doc,'$.text'),'ready',''
             {CODEX_HANDOFF_ROWS}
               AND (s.id=caller.id OR ?3)
               AND length(trim(json_extract(src.doc,'$.text')))>0
             ORDER BY s.id=target.id"
        )
        .replace("JOIN sessions s ON", PARENT_TURN_JOIN),
        params![call.id, state, destination],
    )?;
    Ok(())
}

fn handoff_request_id(
    conn: &Connection,
    input: &crate::interaction::Instruction,
) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT id FROM interaction_session_requests WHERE target_instruction=?1 AND human_id=?2",
            params![input.id, input.human_id],
            |r| r.get::<_, String>(0),
        )
        .optional()?)
}

/// The destination accepted the handoff into its native turn. A portable
/// destination announces only after its adapter proves early incorporation,
/// and only in the caller topic; its own report shows the destination side.
pub(super) fn handoff_running_on(
    conn: &Connection,
    input: &crate::interaction::Instruction,
    local: i64,
) -> Result<()> {
    let Some(call) = handoff_request_id(conn, input)? else {
        return Ok(());
    };
    conn.execute(
        &format!(
            "INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
             SELECT ht.id,s.id,call.human_id,'handoff_running',call.id,
               CASE WHEN s.id=caller.id THEN '▶ '||{TARGET_LABEL}||' started the request · running'
                 ELSE '▶ Working on the request from '||{CALLER_LABEL}||' · running' END,'ready',''
             {CODEX_HANDOFF_ROWS}
               AND i.id=?2 AND call.phase='requested'
               AND ht.from_user_id=call.human_id AND ht.session_id=target.id
               AND (ht.execution_harness='codex'
                 OR (s.id=caller.id AND json_extract(i.doc,'$.native_input_accepted')=1))
             ORDER BY s.id=target.id"
        )
        .replace("JOIN sessions s ON", "JOIN turns ht ON ht.id=?3 JOIN sessions s ON"),
        params![call, input.id, local],
    )?;
    Ok(())
}

/// Publish the canonical completed result of a visible handoff. A portable
/// destination already shows it through its report, so only the caller gets it.
pub(super) fn handoff_result_on(
    conn: &Connection,
    call: &super::session_requests::SessionRequest,
    result: &str,
) -> Result<()> {
    conn.execute(
        &format!(
            "INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
             SELECT r.local_turn,s.id,call.human_id,'handoff_result',call.id,
               CASE WHEN s.id=caller.id THEN '← Result from '||{TARGET_LABEL}
                 ELSE '→ Result for '||{CALLER_LABEL} END
               ||char(10)||char(10)||r.body,'ready',''
             {CODEX_HANDOFF_ROWS}
               AND r.id=?2 AND ht.from_user_id=call.human_id
               AND ht.session_id=target.id AND length(trim(r.body))>0
               AND (s.id=caller.id OR ht.execution_harness='codex')
             ORDER BY s.id=target.id"
        )
        .replace(
            "JOIN sessions s ON",
            "JOIN interaction_results r ON r.id=?2
               AND r.local_turn=json_extract(i.doc,'$.local_turn')
             JOIN turns ht ON ht.id=r.local_turn
             JOIN sessions s ON",
        ),
        params![call.id, result],
    )?;
    Ok(())
}

/// A visible handoff ended without a completed result. Both topics receive
/// only its state; no helper text, draft or private payload is copied.
pub(super) fn handoff_outcome_on(
    conn: &Connection,
    input: &crate::interaction::Instruction,
    state: &str,
) -> Result<()> {
    debug_assert!(matches!(
        state,
        "failed" | "uncertain" | "canceled" | "expired" | "delivered_no_reply"
    ));
    let Some(call) = handoff_request_id(conn, input)? else {
        return Ok(());
    };
    conn.execute(
        &format!(
            "INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
             SELECT parent_turn.id,s.id,call.human_id,'handoff_outcome',call.id||':'||?2,
               CASE WHEN s.id=caller.id THEN '✕ Request to '||{TARGET_LABEL}
                 ELSE '✕ Request from '||{CALLER_LABEL} END
               ||' · '||CASE
                 WHEN ?2='uncertain' AND json_extract(i.doc,'$.native_input_accepted')=1
                 THEN 'It reached the conversation, but I couldn’t confirm a reply.'
                 WHEN ?2='canceled' AND json_extract(i.doc,'$.native_input_accepted')=1
                 THEN 'stopped after it started, without a result'
                 ELSE ?3 END,'ready',''
             {CODEX_HANDOFF_ROWS}
             ORDER BY s.id=target.id"
        )
        .replace("JOIN sessions s ON", PARENT_TURN_JOIN),
        params![
            call,
            state,
            match state {
                "failed" => "failed without a completed result",
                "uncertain" => "I couldn’t confirm it reached the conversation, so I didn’t send it again.",
                "delivered_no_reply" => "It reached the conversation, but I couldn’t confirm a reply.",
                "canceled" => "canceled before it started",
                _ => "expired before it started",
            }
        ],
    )?;
    Ok(())
}

/// A destination turn ended without completing after it accepted a visible
/// handoff. Accepted inputs cannot become rejected, so the turn status decides.
pub(super) fn handoff_turn_failed_on(conn: &Connection, local: i64) -> Result<()> {
    let accepted: Vec<(String, i64)> = {
        let mut query = conn.prepare(
            "SELECT i.id,src.human_id FROM interaction_instructions i
             JOIN interaction_sources src ON src.id=i.input_id AND src.channel='local-session'
             JOIN interaction_session_requests call ON call.target_instruction=i.id
               AND call.phase='requested' AND json_extract(call.doc,'$.report_to_topic')=1
             JOIN turns t ON t.id=?1 AND t.status NOT IN ('running','completed')
             WHERE json_extract(i.doc,'$.local_turn')=?1 AND i.phase='accepted'",
        )?;
        query
            .query_map([local], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    for (id, human) in accepted {
        if let Some(input) = super::interaction::instruction_on(conn, &id, human)? {
            handoff_outcome_on(conn, &input, "failed")?;
        }
    }
    Ok(())
}

// A subscription notice is status attached to an original owned Telegram
// topic. The retained failed turn and current binding give it its audience.
const PORTABLE_CONSOLE_NOTICE_SCOPE: &str = r#"(p.kind='notice' AND p.source LIKE 'console:%'
    AND t.execution_harness='claude' AND t.session_id=s.id AND t.native_thread_id IS NOT NULL
    AND EXISTS(SELECT 1 FROM conversation_entry_generations g
        WHERE g.session_id=s.id AND g.generation=t.execution_generation
          AND t.native_thread_id=(SELECT latest.native_thread_id FROM turns latest
            WHERE latest.session_id=s.id AND latest.execution_harness='claude'
              AND latest.execution_generation=g.generation AND latest.native_thread_id IS NOT NULL
            ORDER BY latest.id DESC LIMIT 1)))"#;

const CLAUDE_QUOTA_SCOPE: &str = r#"(p.kind='claude_quota_notice'
    AND t.status='failed' AND t.execution_harness='claude'
    AND EXISTS(
      SELECT 1 FROM interaction_instructions i
      JOIN interaction_sources x ON x.id=i.input_id AND x.human_id=p.human_id
      JOIN conversation_entry_generations g ON g.session_id=s.id
        AND g.generation=t.execution_generation
      WHERE i.session_id=s.id AND json_extract(i.doc,'$.local_turn')=t.id
        AND i.phase IN ('rejected','uncertain') AND x.channel LIKE 'telegram:%'
        AND x.origin_chat=s.chat_id AND x.origin_thread=s.thread_id AND x.origin_message IS NOT NULL
        AND json_extract(i.doc,'$.subscription_limit.window')||':'||
            json_extract(i.doc,'$.subscription_limit.resets_at')=p.source
        AND json_type(x.doc,'$.tribu_source') IS NOT 'object'
        AND NOT EXISTS(SELECT 1 FROM interaction_session_authors a WHERE a.input_id=x.id)))"#;

// A failure-episode notice belongs to its topic's retained failed turn while
// the episode is still open; a completed turn retires it unsent.
/// The repetition guard's one notice per episode, sent in its own topic.
const REPETITION_NOTICE_SCOPE: &str = r#"(p.kind='repetition_notice' AND t.session_id=s.id
    AND EXISTS(SELECT 1 FROM topic_repetition_trips r
      WHERE p.source='repetition:'||r.id AND r.chat_id=s.chat_id AND r.thread_id=s.thread_id))"#;

/// The failure guard's notice while its episode is open, the one of a person's
/// message while no turn took it (`unsent_messages`), and its all-clear when
/// that notice was sent and the session's latest finished turn completed. It is
/// read in the transaction that claims, and again in the one that sends.
const TURN_FAILURE_SCOPE: &str = r#"(p.kind='turn_failure_notice' AND t.session_id=s.id
    AND (EXISTS(SELECT 1 FROM conversation_inputs c WHERE p.source='original:'||c.id
        AND c.session_id=s.id AND c.human_id=p.human_id
        AND c.phase IN ('claude_rejected','retained_unsent'))
      OR (t.status='failed' AND EXISTS(SELECT 1 FROM turn_failure_incidents f
        WHERE f.incident=p.source AND f.session_id=s.id AND f.human_id=p.human_id
          AND f.resolved_at IS NULL))
      OR (t.status='completed' AND EXISTS(SELECT 1 FROM turn_failure_incidents f
          JOIN topic_publications o ON o.kind=p.kind AND o.source=f.incident
            AND o.session_id=f.session_id AND o.phase='sent'
          WHERE p.source=f.incident||':resolved' AND f.session_id=s.id
            AND f.human_id=p.human_id AND f.resolved_at IS NOT NULL)
        AND EXISTS(SELECT 1 FROM guarded_turns l WHERE l.status='completed' AND l.id=(
          SELECT MAX(n.id) FROM guarded_turns n WHERE n.session_id=s.id)))))"#;

use super::uncertain_notices::{
    DIRECT as UNCERTAIN_NOTICE_DIRECT, SCOPE as UNCERTAIN_NOTICE_SCOPE,
};

pub(super) fn claude_quota_notice_on(
    conn: &Connection,
    instruction: &str,
    local: i64,
    limit: &crate::interaction::SubscriptionLimit,
) -> Result<()> {
    let (Some(window), Some(reset)) = (limit.window.as_deref(), limit.resets_at) else {
        return Ok(());
    };
    if reset <= Utc::now().timestamp() {
        return Ok(());
    }
    conn.execute(
        "INSERT OR IGNORE INTO topic_publications
         (local_turn,session_id,human_id,kind,source,body,phase,instance_id)
         SELECT ?1,i.session_id,x.human_id,'claude_quota_notice',?3,
           CASE WHEN i.phase='rejected' THEN ?5 ELSE ?4 END,'ready',''
         FROM interaction_instructions i
         JOIN interaction_sources x ON x.id=i.input_id
         JOIN sessions s ON s.id=i.session_id AND s.creator_user_id=x.human_id
         JOIN users u ON u.tg_user_id=x.human_id AND u.allowed=1
         JOIN turns t ON t.id=?1 AND t.session_id=i.session_id AND t.execution_harness='claude'
         WHERE i.id=?2 AND i.phase IN ('rejected','uncertain')
           AND json_extract(i.doc,'$.local_turn')=t.id AND x.channel LIKE 'telegram:%'
           AND x.origin_chat=s.chat_id AND x.origin_thread=s.thread_id AND x.origin_message IS NOT NULL
           AND json_type(x.doc,'$.tribu_source') IS NOT 'object'
           AND NOT EXISTS(SELECT 1 FROM interaction_session_authors a WHERE a.input_id=x.id)",
        params![
            local,
            instruction,
            format!("{window}:{reset}"),
            limit.message(),
            limit.refusal_message()
        ],
    )?;
    Ok(())
}

// A paired Conversation original may be projected as soon as the selected
// portable worker confirms incorporation. The original's receipt survives a
// later failed answer, but retirement and generation changes fence delivery.
const PORTABLE_ACCEPTED_ORIGINAL_SCOPE: &str = r#"(p.kind='portable_topic_original'
    AND t.execution_harness<>'codex' AND t.private_handoff=0 AND t.session_id=s.id
    AND EXISTS(
      SELECT 1 FROM interaction_instructions i
      JOIN interaction_sources x ON x.id=i.input_id AND x.human_id=p.human_id
      JOIN conversation_inputs c ON c.id=x.event_id AND c.human_id=p.human_id
      JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
      WHERE i.id=p.source AND i.session_id=s.id
        AND i.phase IN ('submitting','accepted','uncertain')
        AND json_extract(i.doc,'$.local_turn')=t.id
        AND json_extract(i.doc,'$.native_thread')=t.native_thread_id
        AND (json_extract(i.doc,'$.native_input_accepted')=1 OR i.phase='accepted')
        AND x.channel='conversation' AND x.origin_chat=s.chat_id
        AND c.retired=0 AND json_extract(c.doc,'$.paired_actor')=1
        AND NOT EXISTS(SELECT 1 FROM interaction_session_authors a WHERE a.input_id=x.id)
        AND json_type(x.doc,'$.tribu_source') IS NOT 'object'))"#;

pub(super) fn accepted_portable_original_on(
    conn: &Connection,
    input: &crate::interaction::Instruction,
    local: i64,
    entry: SessionKey,
) -> Result<()> {
    if input.target == entry {
        return Ok(());
    }
    let source = super::routing::source_on(conn, &input.id, input.human_id)?;
    if source.channel != "conversation" || source.text.trim().is_empty() {
        return Ok(());
    }
    conn.execute(
        "INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
         SELECT t.id,s.id,?1,'portable_topic_original',i.id,'You · Conversation'||char(10)||?2,'ready',''
         FROM turns t JOIN sessions s ON s.id=t.session_id AND s.creator_user_id=?1
         JOIN interaction_instructions i ON i.id=?3 AND i.session_id=s.id
         JOIN interaction_sources x ON x.id=i.input_id AND x.human_id=?1
         JOIN conversation_inputs c ON c.id=x.event_id AND c.human_id=?1
         WHERE t.id=?4 AND t.from_user_id=?1 AND t.private_handoff=0 AND t.execution_harness<>'codex'
           AND s.chat_id=x.origin_chat AND x.channel='conversation'
           AND c.retired=0 AND json_extract(c.doc,'$.paired_actor')=1
           AND NOT EXISTS(SELECT 1 FROM interaction_session_authors a WHERE a.input_id=x.id)
           AND json_type(x.doc,'$.tribu_source') IS NOT 'object'",
        params![input.human_id, source.text, input.id, local],
    )?;
    Ok(())
}

// The transport receives one derived view of an ordinary completed exchange.
// A Telegram-authored original is already in the human's Telegram chat, so
// the entry projection carries only the reply; legacy rows remain drainable.
const PORTABLE_EXCHANGE_SCOPE: &str = r#"(p.kind IN ('portable_topic_exchange','portable_entry_exchange','portable_topic_original','portable_entry_original')
    AND t.status='completed' AND t.execution_harness<>'codex' AND t.private_handoff=0
    AND EXISTS(
      SELECT 1 FROM interaction_results r
      JOIN interaction_instructions i ON json_extract(i.doc,'$.local_turn')=t.id
        AND json_extract(i.doc,'$.native_turn')=r.native_turn AND i.phase='accepted'
      JOIN interaction_sources x ON x.id=i.input_id AND x.human_id=p.human_id
      JOIN sessions w ON w.id=t.session_id AND w.id=i.session_id AND w.creator_user_id=p.human_id
      JOIN conversation_entry_generations g ON g.session_id=w.id AND g.generation=t.execution_generation
      WHERE r.id=p.source AND r.local_turn=t.id AND r.native_thread=t.native_thread_id
        AND r.item_id='final' AND w.chat_id=s.chat_id AND x.origin_chat=w.chat_id
        AND NOT EXISTS(SELECT 1 FROM interaction_session_authors a WHERE a.input_id=x.id)
        AND json_type(x.doc,'$.tribu_source') IS NOT 'object'
        AND ((p.kind IN ('portable_topic_exchange','portable_topic_original') AND s.id=w.id AND x.channel='conversation'
              AND EXISTS(SELECT 1 FROM conversation_inputs c WHERE c.id=x.event_id
                AND c.human_id=p.human_id AND c.retired=0 AND json_extract(c.doc,'$.paired_actor')=1))
          OR (p.kind IN ('portable_entry_exchange','portable_entry_original') AND s.id<>w.id AND x.channel LIKE 'telegram:%'
              AND x.origin_thread=w.thread_id))))"#;

pub(super) fn portable_exchange_on(
    conn: &Connection,
    input: &crate::interaction::Instruction,
    local: i64,
    entry: SessionKey,
) -> Result<()> {
    let source = super::routing::source_on(conn, &input.id, input.human_id)?;
    if source.tribu_source.is_some()
        || super::session_requests::author_on(conn, &input.input_id)?.is_some()
        || input.target == entry
    {
        return Ok(());
    }
    // The human's own Telegram text is never echoed back into Telegram: the
    // entry topic shares the chat (and Telegram's combined view) with the
    // topic where it was written. Only an app original is projected.
    let (target, kind, label) = match source.channel.as_str() {
        "conversation" => (input.target, "portable_topic_exchange", "Conversation"),
        channel
            if channel.starts_with("telegram:")
                && source.origin.thread_id == input.target.thread_id =>
        {
            (entry, "portable_entry_exchange", "Telegram")
        }
        _ => return Ok(()),
    };
    conn.execute(
        "WITH projection(position,kind) AS (VALUES (0,replace(?2,'_exchange','_original')),(1,?2))
         INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
         SELECT t.id,s.id,?1,projection.kind,r.id,
           CASE WHEN ?2='portable_entry_exchange' THEN '#'||coalesce(nullif(trim(w.session_title),''),'t'||w.thread_id)||' · update'||char(10)||char(10) ELSE '' END
           ||CASE WHEN projection.position=0 THEN 'You · '||?3||char(10)||?4 ELSE r.body END,'ready',''
         FROM projection CROSS JOIN turns t JOIN sessions s ON s.chat_id=?7 AND s.thread_id=?8 AND s.creator_user_id=?1
         JOIN interaction_results r ON r.local_turn=t.id
         JOIN interaction_instructions current ON current.id=?5 AND json_extract(current.doc,'$.native_turn')=r.native_turn
         JOIN sessions w ON w.id=t.session_id
         WHERE t.id=?6 AND t.from_user_id=?1 AND t.private_handoff=0 AND r.item_id='final' AND length(trim(r.body))>0
           AND EXISTS(SELECT 1 FROM users u WHERE u.tg_user_id=?1 AND u.allowed=1)
           AND (projection.position<>0 OR (?2<>'portable_entry_exchange' AND length(trim(?4))>0
             AND NOT EXISTS(SELECT 1 FROM topic_publications original
               WHERE original.local_turn=t.id AND original.session_id=s.id
                 AND original.kind=projection.kind AND original.source=current.id)))
           AND NOT EXISTS(SELECT 1 FROM interaction_public_deliveries d WHERE d.result_id=r.id AND d.human_id=?1
             AND json_extract(d.doc,'$.origin.chat_id')=s.chat_id AND json_extract(d.doc,'$.origin.thread_id')=s.thread_id
             AND (?2='portable_entry_exchange' OR json_type(d.doc,'$.origin.message_id')='integer'))
         ORDER BY projection.position",
        params![input.human_id, kind, label, source.text, input.id, local, target.chat_id, target.thread_id],
    )?;
    Ok(())
}

fn portable_report_delivery_current(
    conn: &Connection,
    delivery: &crate::interaction::Delivery,
    parent: &str,
    human: i64,
) -> Result<bool> {
    let (current, correction) = super::routing::delivery_freshness(conn, delivery)?;
    if !delivery.completed || !current || correction {
        return Ok(false);
    }
    let source = super::routing::source_on(conn, parent, human)?;
    let Some(capture) = super::dialogue::original_order_on(conn, &source)? else {
        return Ok(false);
    };
    conn.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM interaction_request_links old
           JOIN interaction_request_links newer ON newer.request_id=old.request_id
           JOIN interaction_instructions i ON i.id=newer.instruction_id
           JOIN interaction_sources s ON s.id=i.input_id
           JOIN original_ingress_order o ON o.event_id=s.event_id
              AND o.channel=CASE WHEN s.update_id IS NOT NULL THEN 'telegram' ELSE 'conversation' END
           WHERE old.instruction_id=?1 AND o.id>?2 AND s.human_id=?3
             AND i.phase NOT IN ('cancelled','rejected')
             AND json_extract(i.doc,'$.relation.kind')='amends'
             AND NOT EXISTS(SELECT 1 FROM interaction_session_authors a WHERE a.input_id=s.id))",
        params![parent,capture,human], |r| r.get(0)
    ).map_err(Into::into)
}

pub(super) fn accepted_handoff_projection_on(
    conn: &Connection,
    input: &crate::interaction::Instruction,
    local: i64,
) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
         SELECT ?1,i.session_id,call.human_id,'portable_handoff_input',i.id,'Handoff from #'||
           coalesce(nullif(trim(caller.session_title),''),'t'||caller.thread_id)||char(10)||char(10)||
           json_extract(source.doc,'$.text'),'ready',''
         FROM interaction_session_requests call
         JOIN sessions caller ON caller.chat_id=call.caller_chat AND caller.thread_id=call.caller_topic
           AND caller.creator_user_id=call.human_id
         JOIN interaction_instructions i ON i.id=call.target_instruction
         JOIN interaction_sources source ON source.id=i.input_id AND source.channel='local-session'
         WHERE i.id=?2 AND call.human_id=?3 AND call.phase='requested'
           AND json_extract(call.doc,'$.report_to_topic')=1
           AND length(trim(json_extract(source.doc,'$.text')))>0",
        params![local, input.id, input.human_id],
    )?;
    Ok(())
}

pub(super) fn completed_handoff_projection_on(
    conn: &Connection,
    input: &crate::interaction::Instruction,
    local: i64,
    deliveries: &[crate::interaction::Delivery],
) -> Result<()> {
    let Some(delivery) = deliveries.iter().find(|d| d.requests().contains(&input.id)) else {
        return Ok(());
    };
    let parent: Option<String> = conn
        .query_row(
            "SELECT parent_instruction FROM interaction_session_requests
         WHERE target_instruction=?1 AND human_id=?2 AND phase='requested'
           AND json_extract(doc,'$.report_to_topic')=1",
            params![input.id, input.human_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(parent) = parent else {
        return Ok(());
    };
    if !super::session_requests::paired_request_parent_on(conn, input)?
        || !portable_report_delivery_current(conn, delivery, &parent, input.human_id)?
    {
        return Ok(());
    }
    // Fence the early lease if no part reached Telegram. The completion
    // format can then drain it, including after a rollback.
    conn.execute(
        "UPDATE topic_publications SET phase='retired'
         WHERE kind='portable_handoff_input' AND source=?2 AND local_turn=?1 AND human_id=?3
           AND NOT EXISTS (SELECT 1 FROM topic_publication_parts part
             WHERE part.publication=topic_publications.id AND part.phase<>'ready')",
        params![local, input.id, input.human_id],
    )?;
    conn.execute(
        "WITH projection(position,kind) AS (VALUES (0,'portable_report_request'),(1,'portable_report'))
         INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
         SELECT ?1,i.session_id,call.human_id,projection.kind,r.id,
           CASE WHEN projection.position=0 THEN 'Handoff from #'||
             coalesce(nullif(trim(caller.session_title),''),'t'||caller.thread_id)||char(10)||char(10)||
             json_extract(source.doc,'$.text') ELSE r.body END,
           CASE WHEN projection.position=0 AND EXISTS(SELECT 1 FROM topic_publications early
             JOIN topic_publication_parts part ON part.publication=early.id AND part.phase<>'ready'
             WHERE early.kind='portable_handoff_input' AND early.source=i.id AND early.local_turn=?1)
             THEN 'not_selected' ELSE 'ready' END,''
         FROM projection CROSS JOIN interaction_session_requests call
         JOIN sessions caller ON caller.chat_id=call.caller_chat AND caller.thread_id=call.caller_topic
           AND caller.creator_user_id=call.human_id
         JOIN interaction_instructions i ON i.id=call.target_instruction
         JOIN interaction_sources source ON source.id=i.input_id AND source.channel='local-session'
         JOIN interaction_deliveries d ON d.id=?4 AND d.request_id=i.id AND d.human_id=call.human_id
         JOIN interaction_results r ON r.id=d.result_id AND r.local_turn=?1
           AND r.native_turn=json_extract(i.doc,'$.native_turn')
         WHERE i.id=?2 AND call.human_id=?3 AND call.phase='requested'
           AND json_extract(call.doc,'$.report_to_topic')=1
           AND length(trim(r.body))>0
         ORDER BY projection.position",
        params![local,input.id,input.human_id,delivery.id],
    )?;
    Ok(())
}

#[derive(Debug)]
pub struct TopicPublication {
    pub id: i64,
    pub local_turn: i64,
    pub direct: bool,
    pub target: SessionKey,
    pub body: String,
    pub kind: String,
    pub source: String,
}

/// A control receipt belongs to its retained target, not the integrator turn
/// that authored it. It never registers that turn as target conversation input.
pub(super) fn goal_control_on(conn: &Connection, id: &str, phase: &str) -> Result<()> {
    let (doc, human, receipt): (String, i64, Option<String>) = conn.query_row(
        "SELECT doc,human_id,result FROM interaction_goal_controls WHERE id=?",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let doc: serde_json::Value = serde_json::from_str(&doc)?;
    if let Some(raw) = receipt {
        let result: serde_json::Value = serde_json::from_str(&raw)?;
        super::goal_controls::record_attempt_on(
            conn,
            id,
            &json!({"attempt":doc["attempt"],"phase":phase,"result":result}),
            &json!({"author":doc["actor"],"executor":doc["execution_actor"]}),
        )?;
    }
    if doc["recovery"].is_object() {
        // Preserve the exact receipt in shared recovery state. Routine attempts
        // must not send one Telegram control notice each.
        return super::goal_retries::settle_on(conn, id, phase);
    }
    let action = match doc["plan"]["action"].as_str() {
        Some("start") => "start",
        Some("edit") => "edit",
        Some("pause") => "pause",
        Some("resume") => "resume",
        Some("clear") => "clear",
        Some("replace") => "replace",
        _ => return Err(anyhow!("Invalid retained goal action")),
    };
    let outcome = match phase {
        "submitted" => "Submitted; execution is not yet confirmed.",
        "acknowledged" => "Native session acknowledged the goal change.",
        "rejected" => "Rejected; the requested change was not accepted.",
        "known_unsent" | "retained_unsent" => "Not submitted; the goal change was not sent.",
        "partial" => "Partly applied; inspect the result before continuing.",
        "uncertain" => "Outcome unknown; the action will not be replayed automatically.",
        _ => return Err(anyhow!("Invalid goal publication outcome")),
    };
    let author = if doc["delegation"].is_object() {
        "Daimon action"
    } else {
        "Integrator action"
    };
    let body = format!("↪ {author} · goal {action}\n{outcome}");
    let source = json!([id, doc["attempt"], phase]).to_string();
    conn.execute("INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
        VALUES(?1,?2,?3,'control',?4,?5,'ready','')",
        params![doc["actor"]["local"].as_i64(),doc["target_binding"][1].as_i64(),human,source,body])?;
    Ok(())
}

/// Only a cross-session live retirement is a routed action. Ordinary task
/// declarations and same-session withdrawals do not become router traffic.
pub(super) fn task_withdrawal_on(conn: &Connection, id: &str) -> Result<()> {
    let (local,session,human,raw,chat,topic): (Option<i64>,i64,i64,String,i64,i64) = conn.query_row(
        "SELECT h.local_turn,h.session_id,h.requester,h.payload_json,s.chat_id,s.thread_id FROM human_interactions h JOIN sessions s ON s.id=h.session_id WHERE h.id=? AND h.kind='task' AND h.state='cancelled'",
        [id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))?;
    let doc: serde_json::Value = serde_json::from_str(&raw)?;
    let actor = &doc["source"]["agentWithdrawal"]["actor"];
    let Ok(origin) = serde_json::from_value::<SessionKey>(actor["session"].clone()) else {
        return Ok(());
    };
    let Some(local) = local else {
        return Ok(());
    };
    if origin == SessionKey::new(chat, Some(topic)) {
        return Ok(());
    }
    let title = doc["title"]
        .as_str()
        .unwrap_or("Pending request")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect::<String>();
    let body = format!("↪ Integrator action · request withdrawn\n{title}\nNo longer needed.");
    conn.execute("INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id) VALUES(?1,?2,?3,'task_control',?4,?5,'ready','')",
        params![local,session,human,json!([id]).to_string(),body])?;
    Ok(())
}

/// What Gateway holds of one console output after it was offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleReceipt {
    /// Retained now.
    New,
    /// Already retained under the same source.
    Same,
    /// Only protocol metadata: there is nothing to publish.
    Empty,
    /// Not retained: the topic has no turn to anchor it to.
    Missing,
    /// A correction's reply whose turn still runs: its worker hands it over.
    Running,
}

impl ConsoleReceipt {
    pub fn retained(self) -> bool {
        matches!(self, Self::New | Self::Same)
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Same => "same",
            Self::Empty => "empty",
            Self::Missing => "none",
            Self::Running => "running",
        }
    }
}

fn console_receipt_on(
    conn: &Connection,
    key: SessionKey,
    source: &str,
    inserted: bool,
) -> Result<ConsoleReceipt> {
    if inserted {
        return Ok(ConsoleReceipt::New);
    }
    let same: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM topic_publications p JOIN sessions s ON s.id=p.session_id
         WHERE p.kind='notice' AND p.source=?1 AND s.chat_id=?2 AND s.thread_id=?3)",
        params![format!("console:{source}"), key.chat_id, key.thread_id],
        |row| row.get(0),
    )?;
    Ok(if same {
        ConsoleReceipt::Same
    } else {
        ConsoleReceipt::Missing
    })
}

pub(super) fn enqueue_on(
    conn: &Connection,
    local: i64,
    kind: &str,
    source: &str,
    body: &str,
) -> Result<()> {
    if body.trim().is_empty() {
        return Ok(());
    }
    conn.execute("INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
        SELECT p.local_turn,t.session_id,p.human_id,?2,?3,?4,'ready',?5
        FROM topic_projection_turns p JOIN turns t ON t.id=p.local_turn WHERE p.local_turn=?1",
        params![local,kind,source,body,""])?;
    Ok(())
}

pub(super) fn native_on(
    conn: &Connection,
    local: i64,
    thread: &str,
    turn: &str,
    item: &str,
    text: &str,
) -> Result<()> {
    if !super::workflows::native_visible_on(conn, local)? {
        return Ok(());
    }
    let legacy:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM native_recovery_baseline WHERE native_thread=?1 AND native_turn=?2 AND item_id=?3)",params![thread,turn,item],|r|r.get(0))?;
    let internal: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_native_messages
         WHERE native_thread=?1 AND native_turn=?2 AND item_id=?3 AND internal_handoff=1)",
        params![thread, turn, item],
        |row| row.get(0),
    )?;
    if legacy || internal {
        return Ok(());
    }
    enqueue_on(
        conn,
        local,
        "native",
        &json!([thread, turn, item]).to_string(),
        crate::interaction::visible_answer(text),
    )?;
    let entry: Option<(i64, i64, String)> = conn
        .query_row(
            "SELECT c.session_id,c.human_id,COALESCE(NULLIF(w.session_title,''),'Session')
         FROM interaction_native_messages m JOIN conversation_inputs c ON c.id=m.presentation_input
         JOIN turns t ON t.id=m.local_turn JOIN sessions w ON w.id=t.session_id
         WHERE m.local_turn=?1 AND m.native_thread=?2 AND m.native_turn=?3 AND m.item_id=?4
         AND m.phase='commentary' AND c.session_id!=t.session_id AND c.human_id=t.from_user_id
         AND EXISTS(SELECT 1 FROM bot_state b JOIN sessions e ON e.id=c.session_id
             WHERE b.key='telegram_entry_projection' AND b.value=json_array(c.human_id,e.chat_id,e.thread_id))",
            params![local, thread, turn, item],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((entry, human, title)) = entry {
        let body = format!(
            "#{title} · update\n\n{}",
            crate::interaction::visible_answer(text)
        );
        conn.execute("INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
            VALUES(?1,?2,?3,'entry_progress',?4,?5,'ready','')",params![local,entry,human,json!([thread,turn,item]).to_string(),body])?;
    }
    Ok(())
}

fn conversation_echo_on(
    conn: &Connection,
    input: &super::conversation_inputs::ConversationInput,
    local: i64,
) -> Result<()> {
    let selected: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_state WHERE key='telegram_entry_projection' AND value=?1)",
        [json!([input.human, input.entry.chat_id, input.entry.thread_id]).to_string()],
        |r| r.get(0),
    )?;
    // The deploy canary's synthetic original is not the human: keep it in the
    // conversation record, never echo it to Telegram.
    if !selected || crate::client_surface::ClientSurface::is_deploy_canary(input.client) {
        return Ok(());
    }
    let author = if input.voice.is_some() {
        "Your voice transcript"
    } else {
        "You · app"
    };
    conn.execute("INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
        VALUES(?1,?2,?3,'entry_input',?4,?5,'ready','')",params![local,input.session,input.human,input.id,format!("{author}\n\n{}",input.text)])?;
    Ok(())
}

/// The mandatory echo of a Claude-served general's completed exchange: the
/// attributed input, then the reply, once per source. `author` names who
/// spoke (the human through the app, or a Gateway duty). The originals that
/// entered the turn as steers follow its own original, before the reply;
/// any steer the worker answered apart is echoed after it with its answer.
#[allow(clippy::too_many_arguments)]
pub(super) fn portable_general_exchange_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    session: i64,
    local: i64,
    source: &str,
    author: &str,
    input: &str,
    steered: &[super::general_deliveries::SteeredEcho],
) -> Result<()> {
    let selected: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_state WHERE key='telegram_entry_projection' AND value=?1)",
        [json!([human, entry.chat_id, entry.thread_id]).to_string()],
        |r| r.get(0),
    )?;
    if !selected {
        return Ok(());
    }
    let reply: Option<String> = conn
        .query_row(
            "SELECT assistant_text FROM turns WHERE id=?1 AND session_id=?2 AND from_user_id=?3
               AND status='completed' AND execution_harness<>'codex' AND length(trim(assistant_text))>0",
            params![local, session, human],
            |r| r.get(0),
        )
        .optional()?;
    let Some(reply) = reply else {
        return Ok(());
    };
    let mut items = vec![(
        "portable_general_original",
        source,
        format!("{author}\n\n{input}"),
    )];
    for echo in steered.iter().filter(|echo| echo.reply.is_none()) {
        items.push((
            "portable_general_original",
            &echo.source,
            format!("{}\n\n{}", echo.author, echo.input),
        ));
    }
    items.push(("portable_general_exchange", source, reply));
    for echo in steered {
        if let Some(own) = &echo.reply {
            items.push((
                "portable_general_original",
                &echo.source,
                format!("{}\n\n{}", echo.author, echo.input),
            ));
            items.push(("portable_general_exchange", &echo.source, own.clone()));
        }
    }
    for (kind, source, body) in items {
        conn.execute("INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
            VALUES(?1,?2,?3,?4,?5,?6,'ready','')", params![local, session, human, kind, source, body])?;
    }
    Ok(())
}

pub(super) fn conversation_accepted_on(
    conn: &Connection,
    input: &super::conversation_inputs::ConversationInput,
) -> Result<()> {
    if let Some(local) = input.local_turn {
        conversation_echo_on(conn, input, local)?;
    }
    Ok(())
}

pub(super) fn accepted_on(
    conn: &Connection,
    input: &crate::interaction::Instruction,
) -> Result<()> {
    if super::session_requests::author_on(conn, &input.input_id)?.is_some() {
        if let Some(local) = input.local_turn {
            handoff_running_on(conn, input, local)?;
        }
        return Ok(());
    }
    if input.origin.chat_id == input.target.chat_id
        && input.origin.thread_id == input.target.thread_id
    {
        return Ok(());
    }
    let Some(local) = input.local_turn else {
        return Ok(());
    };
    let source: String = conn.query_row(
        "SELECT doc FROM interaction_sources WHERE id=?",
        [&input.input_id],
        |r| r.get(0),
    )?;
    let source: crate::interaction::SourceInput = serde_json::from_str(&source)?;
    let author = if matches!(
        source.channel.as_str(),
        "local-session" | "local-session-result"
    ) {
        "Session message"
    } else if source.transcription.is_some() {
        "Human voice transcript"
    } else {
        "Human message"
    };
    // Original input is source data, including any protocol-looking quotation.
    let body = format!("↪ {author} · via integrator\n\n{}", input.text);
    enqueue_on(conn, local, "input", &input.id, &body)?;
    if source.channel == "conversation"
        && let Ok(original) =
            super::conversation_inputs::read_on(conn, &source.event_id, source.human_id)
        && original.entry == SessionKey::new(source.origin.chat_id, Some(source.origin.thread_id))
        && !original.retired
    {
        conversation_echo_on(conn, &original, local)?;
    }
    Ok(())
}

impl Store {
    pub(crate) fn describe_queued_handoff(
        &self,
        call: &super::session_requests::SessionRequest,
        reason: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE topic_publications AS p
             SET body=substr(body,1,instr(body,char(10))-1-length('queued'))
                      ||?3||substr(body,instr(body,char(10)))
             WHERE p.kind='handoff_request' AND p.source=?1 AND p.human_id=?2
               AND p.phase='ready' AND instr(body,char(10))>0
               AND substr(body,instr(body,char(10))-length(' · queued'),length(' · queued'))=' · queued'
               AND NOT EXISTS(SELECT 1 FROM topic_publication_parts r WHERE r.publication=p.id)
               AND EXISTS(SELECT 1 FROM interaction_session_requests call
                 JOIN interaction_instructions i ON i.id=call.target_instruction
                 JOIN sessions s ON s.id=p.session_id AND s.creator_user_id=call.human_id
                   AND s.chat_id=call.caller_chat AND s.thread_id=call.caller_topic
                 WHERE call.id=p.source AND call.human_id=p.human_id
                   AND call.phase='requested' AND i.phase='queued')",
            params![call.id, call.human, reason],
        )?;
        Ok(())
    }

    pub fn topic_projection_entry_selection(
        &self,
        config: Option<&crate::interaction::InteractionConfig>,
    ) -> Result<()> {
        let selected = config
            .filter(|c| c.telegram_entry_projection)
            .map(|c| json!([c.human_id, c.chat_id, c.topic_id]))
            .unwrap_or(serde_json::Value::Null);
        self.save_bot_state("telegram_entry_projection", &selected.to_string())
    }

    /// Foreground presentation only: reads retained outcomes, never native input.
    pub fn thread_control_notices(
        &self,
        human: i64,
        native: &str,
        after: Option<i64>,
    ) -> Result<serde_json::Value> {
        if native.is_empty()
            || native.len() > 128
            || native.chars().any(char::is_whitespace)
            || native.chars().any(char::is_control)
            || after.is_some_and(|n| n < 0)
        {
            return Err(anyhow!("Invalid notice scope or cursor"));
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        let known: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id WHERE u.allowed=1 AND s.creator_user_id=?1 AND s.codex_thread_id=?2 AND s.force_fresh_thread=0)",params![human,native],|r|r.get(0))?;
        let mut items = Vec::new();
        if known {
            // Legacy publication source IDs are opaque strings. Parse only the
            // typed control source, including when SQLite reorders predicates.
            let order = if after.is_some() { "ASC" } else { "DESC" };
            let mut query = conn.prepare(&format!(
                "SELECT p.id,p.body FROM topic_publications p
                JOIN sessions s ON s.id=p.session_id WHERE p.kind IN ('control','task_control') AND p.human_id=?1 AND s.creator_user_id=?1
                AND s.codex_thread_id=?2 AND s.force_fresh_thread=0 AND {CONTROL_NOTICE_SCOPE}
                AND p.id>?3 ORDER BY p.id {order} LIMIT 33"
            ))?;
            items = query.query_map(params![human,native,after.unwrap_or(0)],|r| {
                let sequence: i64 = r.get(0)?;
                Ok(json!({"id":format!("publication:{sequence}"),"sequence":sequence,"source":"interaction","text":r.get::<_,String>(1)?}))
            })?.collect::<rusqlite::Result<Vec<_>>>()?;
        }
        let more = items.len() > 32;
        items.truncate(32);
        if after.is_none() {
            items.reverse();
        }
        let cursor = items
            .last()
            .and_then(|v| v["sequence"].as_i64())
            .unwrap_or(after.unwrap_or(0));
        Ok(
            json!({"schema":"telecodex.thread-notices/v1","native_thread":native,"available":known,
            "history":after.is_none(),"history_truncated":after.is_none() && more,
            "cursor":cursor,"has_more":after.is_some() && more,"items":items}),
        )
    }

    pub(super) fn init_topic_publications(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch("CREATE TABLE IF NOT EXISTS topic_projection_turns(local_turn INTEGER PRIMARY KEY REFERENCES turns(id),human_id INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS topic_publications(id INTEGER PRIMARY KEY AUTOINCREMENT,local_turn INTEGER NOT NULL REFERENCES turns(id),session_id INTEGER NOT NULL REFERENCES sessions(id),human_id INTEGER NOT NULL,kind TEXT NOT NULL,source TEXT NOT NULL,body TEXT NOT NULL,phase TEXT NOT NULL,instance_id TEXT NOT NULL,UNIQUE(kind,source,session_id));
            CREATE INDEX IF NOT EXISTS topic_publications_pending ON topic_publications(session_id,phase,id);
            CREATE TABLE IF NOT EXISTS topic_publication_parts(publication INTEGER NOT NULL REFERENCES topic_publications(id),part INTEGER NOT NULL,body TEXT NOT NULL,phase TEXT NOT NULL,message_id INTEGER,PRIMARY KEY(publication,part));")?;
        // When the publication was created (RFC 3339, UTC). Readers order replies
        // published outside a turn by it: `local_turn` is only the anchor turn.
        // One trigger covers every writer of the journal, including INSERT ...
        // SELECT forms; rows written before this column existed keep NULL.
        super::add_column_if_missing(&conn, "topic_publications", "created_at", "TEXT")?;
        conn.execute_batch(
            "CREATE TRIGGER IF NOT EXISTS topic_publication_created_at AFTER INSERT ON topic_publications
             WHEN NEW.created_at IS NULL BEGIN
               UPDATE topic_publications SET created_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=NEW.id;
             END;",
        )?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS interaction_handoff_acknowledgement_audience (
                publication INTEGER PRIMARY KEY REFERENCES topic_publications(id) ON DELETE CASCADE,
                generation TEXT NOT NULL,
                wait_for_telegram INTEGER NOT NULL CHECK(wait_for_telegram IN (0,1))
            );",
        )?;
        conn.execute_batch("CREATE INDEX IF NOT EXISTS topic_publication_control_feed ON topic_publications(session_id,id) WHERE kind IN ('control','task_control');")?;
        conn.execute_batch("CREATE TABLE IF NOT EXISTS direct_topic_turns(local_turn INTEGER PRIMARY KEY REFERENCES topic_projection_turns(local_turn));")?;
        conn.execute("UPDATE topic_publications SET phase=CASE WHEN EXISTS(SELECT 1 FROM topic_publication_parts p WHERE p.publication=topic_publications.id AND p.phase IN ('sending','uncertain')) THEN 'uncertain' ELSE 'ready' END WHERE phase='publishing' AND instance_id!=?",[&self.instance_id])?;
        conn.execute("UPDATE topic_publication_parts SET phase='uncertain' WHERE phase='sending' AND publication IN (SELECT id FROM topic_publications WHERE phase='uncertain')",[])?;
        Ok(())
    }

    pub(super) fn init_report_request_view(&self) -> Result<()> {
        let report_scope =
            PORTABLE_REPORT_SCOPE.replace("{REPORT_PARENT_SCOPE}", REPORT_PARENT_SCOPE);
        let request_current =
            REPORT_REQUEST_CURRENT.replace("{REPORT_PARENT_CURRENT}", REPORT_PARENT_CURRENT);
        let definition = format!(
            "CREATE VIEW visible_portable_report_requests AS
             SELECT p.id,p.source,p.session_id,p.local_turn,p.human_id,p.body
             FROM topic_publications p JOIN turns t ON t.id=p.local_turn JOIN sessions s ON s.id=p.session_id
             JOIN users u ON u.tg_user_id=p.human_id
             WHERE p.kind='portable_report_request'
               AND u.allowed=1 AND s.creator_user_id=p.human_id AND t.from_user_id=p.human_id
               AND {report_scope} AND {request_current}"
        );
        let early = format!(
            "CREATE VIEW visible_portable_handoff_inputs AS
             SELECT p.id,p.source,p.session_id,p.local_turn,p.human_id,p.body
             FROM topic_publications p JOIN turns t ON t.id=p.local_turn
             JOIN sessions s ON s.id=p.session_id JOIN users u ON u.tg_user_id=p.human_id
             JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
             JOIN interaction_instructions i ON i.id=p.source AND i.session_id=s.id
               AND json_extract(i.doc,'$.local_turn')=t.id
               AND json_extract(i.doc,'$.native_thread')=t.native_thread_id
             JOIN interaction_session_requests call ON call.target_instruction=i.id AND call.human_id=p.human_id
             LEFT JOIN bot_state epoch ON epoch.key='stop_admission_epoch:'||p.human_id
             JOIN interaction_instructions parent ON parent.id=call.parent_instruction
             JOIN interaction_sources src ON src.id=parent.input_id AND src.human_id=call.human_id
             JOIN original_ingress_order original ON original.event_id=src.event_id
               AND original.channel=CASE WHEN src.update_id IS NOT NULL THEN 'telegram' ELSE 'conversation' END
             WHERE p.kind='portable_handoff_input' AND t.session_id=s.id
               AND u.allowed=1 AND s.creator_user_id=p.human_id AND t.from_user_id=p.human_id
               AND i.phase IN ('submitting','accepted','uncertain')
               AND t.status IN ('running','completed','failed')
               AND NOT EXISTS(SELECT 1 FROM bot_state stop WHERE stop.key='stopped_turn:'||t.id)
               AND json_extract(i.doc,'$.native_input_accepted')=1
               AND json_extract(call.doc,'$.epoch')=coalesce(epoch.value,'initial')
               AND json_extract(call.doc,'$.report_to_topic')=1 AND call.phase IN ('requested','returned')
               AND NOT EXISTS(SELECT 1 FROM interaction_session_withdrawals w WHERE w.parent_instruction=parent.id)
               AND {REPORT_PARENT_SCOPE} AND {REPORT_PARENT_CURRENT}",
        );
        let acknowledgements = format!(
            "CREATE VIEW visible_handoff_acknowledgements AS
             SELECT p.id,p.source,p.session_id,p.human_id,p.body,t.completed_at,
               audience.generation,audience.wait_for_telegram,p.phase,
               EXISTS(SELECT 1 FROM interaction_session_requests call
                 JOIN interaction_handoff_acknowledgements a ON a.instruction=call.target_instruction
                 JOIN interaction_instructions i ON i.id=a.instruction
                 WHERE call.id=p.source AND i.session_id=p.session_id
                   AND a.question IS NOT NULL AND i.phase='retained_unsent'
                   AND NOT EXISTS(SELECT 1 FROM interaction_handoff_clarifications answer
                     WHERE answer.instruction=a.instruction)) AS clarification_pending
             FROM topic_publications p
             JOIN turns t ON t.id=p.local_turn
             JOIN sessions s ON s.id=p.session_id
             JOIN users u ON u.tg_user_id=p.human_id
             JOIN interaction_handoff_acknowledgement_audience audience ON audience.publication=p.id
             JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=audience.generation
             WHERE u.allowed=1 AND s.creator_user_id=p.human_id AND t.from_user_id=p.human_id
               AND {HANDOFF_ACK_SCOPE}"
        );
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        for (name, definition) in [
            ("visible_handoff_acknowledgements", acknowledgements),
            ("visible_portable_report_requests", definition),
            ("visible_portable_handoff_inputs", early),
        ] {
            let existing: Option<String> = tx
                .query_row(
                    "SELECT sql FROM sqlite_schema WHERE type='view' AND name=?1",
                    [name],
                    |row| row.get(0),
                )
                .optional()?;
            if existing.as_deref() != Some(definition.as_str()) {
                tx.execute_batch(&format!("DROP VIEW IF EXISTS {name}"))?;
                tx.execute_batch(&definition)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn topic_projection_register(&self, local: i64, human: i64, key: SessionKey) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let valid: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM turns t JOIN sessions s ON s.id=t.session_id JOIN users u ON u.tg_user_id=s.creator_user_id WHERE t.id=?1 AND t.from_user_id=?2 AND s.creator_user_id=?2 AND u.allowed=1 AND s.chat_id=?3 AND s.thread_id=?4)",params![local,human,key.chat_id,key.thread_id],|r|r.get(0))?;
        if !valid {
            return Err(anyhow!("Topic projection ownership changed"));
        }
        conn.execute(
            "INSERT OR IGNORE INTO topic_projection_turns(local_turn,human_id) VALUES(?1,?2)",
            params![local, human],
        )?;
        Ok(())
    }

    pub fn topic_direct_register(&self, local: i64, human: i64, key: SessionKey) -> Result<()> {
        self.topic_projection_register(local, human, key)?;
        self.conn.lock().expect("store mutex poisoned").execute(
            "INSERT OR IGNORE INTO direct_topic_turns(local_turn) VALUES(?)",
            [local],
        )?;
        Ok(())
    }

    pub fn topic_publication_owner(&self, key: SessionKey) -> Result<Option<i64>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row("SELECT s.creator_user_id FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id WHERE s.chat_id=?1 AND s.thread_id=?2 AND u.allowed=1",params![key.chat_id,key.thread_id],|r|r.get(0)).optional()?)
    }

    /// Publish output a persistent Claude console produced outside any Gateway
    /// turn (a finished background agent, a goal iteration) in its topic.
    /// Anchored to the topic's latest projected turn; `source` dedups retries.
    /// The receipt says what Gateway holds: only a retained row is published.
    pub fn topic_console_output(
        &self,
        key: crate::models::SessionKey,
        human: i64,
        source: &str,
        text: &str,
    ) -> Result<ConsoleReceipt> {
        // Console output is a native answer: its coverage declaration is
        // protocol metadata and never reaches the topic.
        let text = crate::interaction::visible_answer(text);
        if text.trim().is_empty() {
            return Ok(ConsoleReceipt::Empty);
        }
        let conn = self.conn.lock().expect("store mutex poisoned");
        let local: Option<i64> = conn
            .query_row(
                "SELECT p.local_turn FROM topic_projection_turns p JOIN turns t ON t.id=p.local_turn
                 JOIN sessions s ON s.id=t.session_id
                 JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
                 WHERE s.chat_id=?1 AND s.thread_id=?2 AND p.human_id=?3
                  AND t.execution_harness='claude' AND t.native_thread_id IS NOT NULL
                 ORDER BY p.local_turn DESC LIMIT 1",
                params![key.chat_id, key.thread_id, human],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(local) = local {
            enqueue_on(&conn, local, "notice", &format!("console:{source}"), text)?;
            return console_receipt_on(&conn, key, source, conn.changes() > 0);
        }
        // Topics whose turns are never projected (session requests, results)
        // anchor the notice to their latest turn directly.
        let inserted = conn.execute(
            "INSERT OR IGNORE INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id)
             SELECT t.id,t.session_id,?3,'notice',?4,?5,'ready',''
             FROM turns t JOIN sessions s ON s.id=t.session_id
             JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
             JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
             WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND t.from_user_id=?3
                AND t.execution_harness='claude' AND t.native_thread_id IS NOT NULL
             ORDER BY t.id DESC LIMIT 1",
            params![key.chat_id, key.thread_id, human, format!("console:{source}"), text],
        )?;
        console_receipt_on(&conn, key, source, inserted > 0)
    }

    pub fn topic_publication_notice(&self, local: i64, text: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        enqueue_on(
            &conn,
            local,
            "notice",
            &format!("collector:{local}"),
            crate::interaction::visible_answer(text),
        )
    }

    pub fn topic_projection_active(&self, local: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM topic_projection_turns WHERE local_turn=?)",
            [local],
            |r| r.get(0),
        )?)
    }

    pub(crate) fn claude_quota_notice_retained(
        &self,
        session: i64,
        human: i64,
        limit: &crate::interaction::SubscriptionLimit,
    ) -> Result<bool> {
        let (Some(window), Some(reset)) = (limit.window.as_deref(), limit.resets_at) else {
            return Ok(false);
        };
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM topic_publications
             WHERE session_id=?1 AND human_id=?2 AND kind='claude_quota_notice' AND source=?3)",
            params![session, human, format!("{window}:{reset}")],
            |row| row.get(0),
        )?)
    }

    pub fn topic_publication_targets(&self) -> Result<Vec<SessionKey>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query=conn.prepare("SELECT DISTINCT s.chat_id,s.thread_id FROM topic_publications p JOIN sessions s ON s.id=p.session_id WHERE p.phase='ready' AND NOT (p.kind='foundation' OR (p.kind='notice' AND p.source LIKE 'foundation:%')) LIMIT 512")?;
        Ok(query
            .query_map([], |r| Ok(SessionKey::new(r.get(0)?, Some(r.get(1)?))))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn topic_handoff_targets(&self) -> Result<Vec<SessionKey>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query=conn.prepare("SELECT DISTINCT s.chat_id,s.thread_id FROM topic_publications p JOIN sessions s ON s.id=p.session_id WHERE p.phase='ready' AND p.kind IN ('handoff_request','handoff_running','handoff_result','handoff_outcome','handoff_acknowledgement') LIMIT 512")?;
        Ok(query
            .query_map([], |r| Ok(SessionKey::new(r.get(0)?, Some(r.get(1)?))))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// SQLite serializes the queue per destination, independent of its producer.
    pub fn topic_publication_claim(
        &self,
        key: SessionKey,
        human: i64,
    ) -> Result<Option<TopicPublication>> {
        self.topic_publication_claim_lane(key, human, false)
    }
    pub fn topic_publication_claim_files(
        &self,
        key: SessionKey,
        human: i64,
    ) -> Result<Option<TopicPublication>> {
        self.topic_publication_claim_lane(key, human, true)
    }
    fn topic_publication_claim_lane(
        &self,
        key: SessionKey,
        human: i64,
        files: bool,
    ) -> Result<Option<TopicPublication>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let report_scope =
            PORTABLE_REPORT_SCOPE.replace("{REPORT_PARENT_SCOPE}", REPORT_PARENT_SCOPE);
        let busy: bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM topic_publications p JOIN sessions s ON s.id=p.session_id WHERE s.chat_id=?1 AND s.thread_id=?2 AND p.phase='publishing' AND (p.kind='artifact')=?3)",params![key.chat_id,key.thread_id,files],|r|r.get(0))?;
        if busy {
            return Ok(None);
        }
        loop {
            let row:Option<(i64,String,bool,String,String,i64,bool)>=tx.query_row(&format!("SELECT p.id,p.body,COALESCE((u.allowed=1 AND s.creator_user_id=p.human_id AND t.from_user_id=p.human_id AND (((p.kind NOT IN ('artifact','control','task_control','portable_report','portable_report_request','portable_handoff_input','portable_topic_exchange','portable_entry_exchange','portable_topic_original','portable_entry_original','claude_quota_notice','turn_failure_notice','repetition_notice','uncertain_original_notice','portable_general_original','portable_general_exchange','handoff_request','handoff_running','handoff_result','handoff_outcome','handoff_acknowledgement') AND s.codex_thread_id=t.native_thread_id AND s.force_fresh_thread=0) OR {CONTROL_NOTICE_SCOPE} OR {ENTRY_PROGRESS_SCOPE} OR {ENTRY_INPUT_SCOPE} OR (p.kind='portable_handoff_input' AND EXISTS(SELECT 1 FROM visible_portable_handoff_inputs h WHERE h.id=p.id)) OR ({report_scope} AND (p.kind='portable_report' OR EXISTS(SELECT 1 FROM visible_portable_report_requests h WHERE h.id=p.id))) OR {PORTABLE_EXCHANGE_SCOPE} OR {CODEX_HANDOFF_SCOPE} OR {HANDOFF_ACK_SCOPE} OR {PORTABLE_ACCEPTED_ORIGINAL_SCOPE} OR {PORTABLE_GENERAL_SCOPE} OR {CLAUDE_QUOTA_SCOPE} OR {TURN_FAILURE_SCOPE} OR {PORTABLE_CONSOLE_NOTICE_SCOPE} OR {REPETITION_NOTICE_SCOPE} OR {UNCERTAIN_NOTICE_SCOPE} OR (p.kind='notice' AND t.native_thread_id IS NULL)) OR (p.kind='artifact' AND EXISTS(SELECT 1 FROM interaction_artifacts a JOIN interaction_artifact_blobs b ON b.sha256=a.sha256 WHERE a.id=p.source AND a.source_local=p.local_turn AND a.source_session=p.session_id AND a.human_id=p.human_id AND a.phase='ready' AND b.present=1 AND julianday(a.expires_at)>julianday('now'))))),0),p.kind,p.source,p.local_turn,((p.kind IN ('claude_quota_notice','turn_failure_notice','repetition_notice') AND (p.source NOT LIKE 'original:%' OR EXISTS(SELECT 1 FROM general_telegram_originals o WHERE p.source='original:'||o.input_id))) OR {UNCERTAIN_NOTICE_DIRECT} OR (p.kind NOT IN ('uncertain_original_notice','control','task_control','entry_progress','entry_input') AND p.source NOT LIKE 'original:%' AND EXISTS(SELECT 1 FROM direct_topic_turns pt WHERE pt.local_turn=p.local_turn))) FROM topic_publications p JOIN sessions s ON s.id=p.session_id JOIN turns t ON t.id=p.local_turn JOIN users u ON u.tg_user_id=p.human_id WHERE s.chat_id=?1 AND s.thread_id=?2 AND p.human_id=?3 AND p.phase='ready' AND NOT (p.kind='foundation' OR (p.kind='notice' AND p.source LIKE 'foundation:%')) AND (p.kind='artifact')=?4 AND NOT {NOTICE_WAITS} ORDER BY p.id LIMIT 1"),params![key.chat_id,key.thread_id,human,files],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).optional()?;
            let Some((id, body, valid, kind, source, local_turn, direct)) = row else {
                tx.commit()?;
                return Ok(None);
            };
            tx.execute(
                "UPDATE topic_publications SET phase=?2,instance_id=?3 WHERE id=?1",
                params![
                    id,
                    if valid { "publishing" } else { "retired" },
                    &self.instance_id
                ],
            )?;
            if valid {
                tx.commit()?;
                return Ok(Some(TopicPublication {
                    id,
                    local_turn,
                    direct,
                    target: key,
                    body,
                    kind,
                    source,
                }));
            }
        }
    }

    pub fn topic_file_caption(&self, id: i64) -> Result<String> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let name: String = conn.query_row(
            "SELECT a.name FROM topic_publications p
             JOIN interaction_artifacts a ON a.id=p.source
             JOIN interaction_native_messages m ON m.local_turn=a.source_local
               AND m.native_thread=a.native_thread AND m.native_turn=a.native_turn AND m.item_id=a.native_item
             WHERE p.id=?1 AND p.kind='artifact'",
            [id], |row| row.get(0),
        )?;
        Ok(format!("File · {name}"))
    }

    pub fn topic_publication_parts(
        &self,
        id: i64,
        chunks: &[String],
    ) -> Result<Vec<(i64, String)>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let own:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM topic_publications WHERE id=?1 AND phase='publishing' AND instance_id=?2)",params![id,&self.instance_id],|r|r.get(0))?;
        if !own {
            return Err(anyhow!("Topic publication lease changed"));
        }
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM topic_publication_parts WHERE publication=?",
            [id],
            |r| r.get(0),
        )?;
        if count == 0 {
            if chunks.is_empty() {
                return Err(anyhow!("Invalid topic publication parts"));
            }
            for (part, body) in chunks.iter().enumerate() {
                tx.execute(
                    "INSERT INTO topic_publication_parts VALUES(?1,?2,?3,'ready',NULL)",
                    params![id, part as i64, body],
                )?;
            }
        }
        let parts = {
            let mut q=tx.prepare("SELECT part,body FROM topic_publication_parts WHERE publication=? AND phase='ready' ORDER BY part")?;
            q.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        tx.commit()?;
        Ok(parts)
    }

    /// A disabled secondary projection cannot hold the destination's direct
    /// output lane. The retained notice remains readable without a send claim.
    pub fn topic_publication_not_selected(&self, id: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let changed = conn.execute("UPDATE topic_publications SET phase='not_selected' WHERE id=?1 AND phase='publishing' AND instance_id=?2 AND NOT EXISTS(SELECT 1 FROM topic_publication_parts WHERE publication=?1 AND phase IN ('sending','uncertain'))",params![id,self.instance_id])?;
        if changed != 1 {
            return Err(anyhow!(
                "Publication selection changed or delivery is uncertain"
            ));
        }
        Ok(())
    }

    /// Called after Telegram cooldown, immediately before one network attempt.
    pub fn topic_publication_reserve(&self, id: i64, part: i64) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let report: Option<(String, Option<String>, Option<String>, i64)> = tx
            .query_row(
                "SELECT p.kind,d.doc,call.parent_instruction,p.human_id
             FROM topic_publications p
             LEFT JOIN interaction_deliveries d ON p.kind='portable_report'
                  AND d.result_id=p.source AND d.human_id=p.human_id
             LEFT JOIN interaction_session_requests call ON call.target_instruction=d.request_id
             WHERE p.id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if let Some((kind, raw, parent, human)) = report
            && kind == "portable_report"
        {
            let Some((raw, parent)) = raw.zip(parent) else {
                return Ok(false);
            };
            let delivery: crate::interaction::Delivery = serde_json::from_str(&raw)?;
            if !portable_report_delivery_current(&tx, &delivery, &parent, human)? {
                return Ok(false);
            }
        }
        let exchange: Option<(String, i64)> = tx
            .query_row(
                "SELECT source,human_id FROM topic_publications
             WHERE id=?1 AND kind IN ('portable_topic_exchange','portable_entry_exchange')",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((result, human)) = exchange {
            let mut query = tx.prepare(
                "SELECT doc FROM interaction_public_deliveries WHERE result_id=?1 AND human_id=?2",
            )?;
            let mut rows = query.query(params![result, human])?;
            let mut eligible = false;
            while let Some(row) = rows.next()? {
                let raw: String = row.get(0)?;
                let delivery: crate::interaction::Delivery = serde_json::from_str(&raw)?;
                if super::routing::delivery_freshness(&tx, &delivery)?.1 {
                    return Ok(false);
                }
                eligible = true;
            }
            if !eligible {
                return Ok(false);
            }
        }
        let report_scope =
            PORTABLE_REPORT_SCOPE.replace("{REPORT_PARENT_SCOPE}", REPORT_PARENT_SCOPE);
        let changed = tx.execute(&format!("UPDATE topic_publication_parts SET phase='sending' WHERE publication=?1 AND part=?2 AND phase='ready' AND EXISTS(SELECT 1 FROM topic_publications p JOIN turns t ON t.id=p.local_turn JOIN sessions s ON s.id=p.session_id JOIN users u ON u.tg_user_id=p.human_id WHERE p.id=?1 AND p.phase='publishing' AND NOT (p.kind='foundation' OR (p.kind='notice' AND p.source LIKE 'foundation:%')) AND p.instance_id=?3 AND u.allowed=1 AND s.creator_user_id=p.human_id AND t.from_user_id=p.human_id AND (((p.kind NOT IN ('artifact','control','task_control','portable_report','portable_report_request','portable_handoff_input','portable_topic_exchange','portable_entry_exchange','portable_topic_original','portable_entry_original','claude_quota_notice','turn_failure_notice','repetition_notice','uncertain_original_notice','portable_general_original','portable_general_exchange','handoff_request','handoff_running','handoff_result','handoff_outcome','handoff_acknowledgement') AND s.codex_thread_id=t.native_thread_id AND s.force_fresh_thread=0) OR {CONTROL_NOTICE_SCOPE} OR {ENTRY_PROGRESS_SCOPE} OR {ENTRY_INPUT_SCOPE} OR (p.kind='portable_handoff_input' AND EXISTS(SELECT 1 FROM visible_portable_handoff_inputs h WHERE h.id=p.id)) OR ({report_scope} AND (p.kind='portable_report' OR EXISTS(SELECT 1 FROM visible_portable_report_requests h WHERE h.id=p.id))) OR {PORTABLE_EXCHANGE_SCOPE} OR {CODEX_HANDOFF_SCOPE} OR {HANDOFF_ACK_SCOPE} OR {PORTABLE_ACCEPTED_ORIGINAL_SCOPE} OR {PORTABLE_GENERAL_SCOPE} OR {CLAUDE_QUOTA_SCOPE} OR {TURN_FAILURE_SCOPE} OR {PORTABLE_CONSOLE_NOTICE_SCOPE} OR {REPETITION_NOTICE_SCOPE} OR {UNCERTAIN_NOTICE_SCOPE} OR (p.kind='notice' AND t.native_thread_id IS NULL)) OR (p.kind='artifact' AND EXISTS(SELECT 1 FROM interaction_artifacts a JOIN interaction_artifact_blobs b ON b.sha256=a.sha256 WHERE a.id=p.source AND a.source_local=p.local_turn AND a.source_session=p.session_id AND a.human_id=p.human_id AND a.phase='ready' AND b.present=1 AND julianday(a.expires_at)>julianday('now')))))"),params![id,part,&self.instance_id])?==1;
        tx.commit()?;
        Ok(changed)
    }

    pub fn topic_publication_receipt(
        &self,
        id: i64,
        part: i64,
        message: Option<i64>,
        rejected: bool,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let changed=tx.execute("UPDATE topic_publication_parts SET phase=?3,message_id=?4 WHERE publication=?1 AND part=?2 AND phase='sending' AND EXISTS(SELECT 1 FROM topic_publications p WHERE p.id=?1 AND p.phase='publishing' AND p.instance_id=?5)",params![id,part,if message.is_some(){"sent"}else if rejected{"rejected"}else{"uncertain"},message,&self.instance_id])?;
        if changed != 1 {
            return Err(anyhow!("Topic publication receipt ownership changed"));
        }
        if let Some(message) = message {
            let exchange: Option<(String, i64, i64, i64, i64)> = tx
                .query_row(
                    "SELECT p.source,p.human_id,t.session_id,s.chat_id,s.thread_id
                 FROM topic_publications p JOIN turns t ON t.id=p.local_turn
                 JOIN sessions s ON s.id=p.session_id WHERE p.id=?1
                   AND p.kind IN ('portable_topic_exchange','portable_entry_exchange')",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()?;
            if let Some((result, human, session, chat, topic)) = exchange {
                let mut query = tx.prepare(
                    "SELECT request_id FROM interaction_public_deliveries
                     WHERE result_id=?1 AND human_id=?2
                     UNION SELECT member.request_id FROM interaction_public_deliveries d
                     JOIN interaction_delivery_requests member ON member.delivery_id=d.id
                     WHERE d.result_id=?1 AND d.human_id=?2 ORDER BY request_id",
                )?;
                let requests = query
                    .query_map(params![result, human], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<String>>>()?;
                if !requests.is_empty() {
                    super::routing::bind_message(
                        &tx,
                        &crate::interaction::ReturnRoute {
                            chat_id: chat,
                            thread_id: topic,
                            message_id: Some(message),
                        },
                        human,
                        session,
                        &requests,
                    )?;
                }
            }
            tx.execute("INSERT OR IGNORE INTO handoff_messages(chat_id,thread_id,message_id,turn_id,text) SELECT s.chat_id,s.thread_id,?3,p.local_turn,x.body FROM topic_publications p JOIN sessions s ON s.id=p.session_id JOIN topic_publication_parts x ON x.publication=p.id WHERE p.id=?1 AND x.part=?2",params![id,part,message])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// What was not sent is retired, except the notice of a message that no turn
    /// is known to have taken: it went on its way between the claim and the send,
    /// and may even be back when this is read.
    pub fn topic_publication_finish(&self, id: i64) -> Result<()> {
        // It can be claimed now, or waits.
        let uncertain_notice_owed = format!(
            "p.kind='uncertain_original_notice' AND ({NOTICE_WAITS}
              OR EXISTS(SELECT 1 FROM turns t WHERE t.id=p.local_turn AND {UNCERTAIN_NOTICE_SCOPE}))"
        );
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(&format!("UPDATE topic_publications AS p SET phase=CASE WHEN EXISTS(SELECT 1 FROM topic_publication_parts x WHERE x.publication=?1 AND x.phase IN ('sending','uncertain')) THEN 'uncertain' WHEN EXISTS(SELECT 1 FROM topic_publication_parts x WHERE x.publication=?1 AND x.phase='rejected') THEN 'rejected' WHEN NOT EXISTS(SELECT 1 FROM topic_publication_parts x WHERE x.publication=?1 AND x.phase!='sent') THEN 'sent' WHEN p.kind='turn_failure_notice' AND p.source LIKE 'original:%' AND EXISTS(SELECT 1 FROM conversation_inputs c WHERE c.id=substr(p.source,10) AND {DEBT}) THEN 'ready' WHEN {uncertain_notice_owed} THEN 'ready' ELSE 'retired' END WHERE id=?1 AND phase='publishing' AND instance_id=?2"),params![id,&self.instance_id])?;
        Ok(())
    }

    pub fn topic_publication_release(&self, id: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute("UPDATE topic_publications SET phase=CASE WHEN EXISTS(SELECT 1 FROM topic_publication_parts p WHERE p.publication=?1 AND p.phase IN ('sending','uncertain')) THEN 'uncertain' ELSE 'ready' END WHERE id=?1 AND phase='publishing' AND instance_id=?2",params![id,&self.instance_id])?;
        Ok(())
    }

    pub fn topic_publication_retry(&self, id: i64, part: i64) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let changed=tx.execute("UPDATE topic_publication_parts SET phase='ready' WHERE publication=?1 AND part=?2 AND phase='sending' AND EXISTS(SELECT 1 FROM topic_publications p WHERE p.id=?1 AND p.phase='publishing' AND p.instance_id=?3)",params![id,part,&self.instance_id])?;
        if changed != 1 {
            return Err(anyhow!("Topic retry lease changed"));
        }
        // A cooldown proves this attempt was not sent. If the answer settled
        // during the attempt, switch back to its compatible request row only
        // when there is no acknowledged or uncertain prefix.
        let fallback = tx.execute(
            "UPDATE topic_publications AS final SET phase='ready'
             WHERE final.kind='portable_report_request' AND final.phase='not_selected'
               AND EXISTS (SELECT 1 FROM topic_publications early
                 JOIN interaction_deliveries d ON d.request_id=early.source
                   AND d.result_id=final.source AND d.human_id=final.human_id
                 WHERE early.id=?1 AND early.kind='portable_handoff_input'
                   AND early.local_turn=final.local_turn AND early.session_id=final.session_id
                   AND early.human_id=final.human_id)
               AND NOT EXISTS(SELECT 1 FROM topic_publication_parts part
                 WHERE part.publication=?1 AND part.phase<>'ready')",
            [id],
        )?;
        tx.execute(
            "UPDATE topic_publications SET phase=?3 WHERE id=?1 AND instance_id=?2",
            params![
                id,
                &self.instance_id,
                if fallback == 1 { "retired" } else { "ready" }
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn topic_publication_inventory(&self, human: i64) -> Result<serde_json::Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query=conn.prepare("SELECT p.id,s.chat_id,s.thread_id,p.kind,p.phase,p.body,(SELECT COUNT(*) FROM topic_publication_parts x WHERE x.publication=p.id AND x.phase='sent') FROM topic_publications p JOIN sessions s ON s.id=p.session_id JOIN users u ON u.tg_user_id=p.human_id WHERE p.human_id=? AND s.creator_user_id=p.human_id AND u.allowed=1 ORDER BY p.id DESC LIMIT 256")?;
        let items=query.query_map([human],|r|{let body:String=r.get(5)?;Ok(json!({"id":r.get::<_,i64>(0)?,"chat":r.get::<_,i64>(1)?,"topic":r.get::<_,i64>(2)?,"kind":r.get::<_,String>(3)?,"phase":r.get::<_,String>(4)?,"preview":body.chars().take(300).collect::<String>(),"acknowledged_parts":r.get::<_,i64>(6)?}))})?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"schema":"telecodex.topic-publications/v1","items":items,"bounded":256}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn execution(store: &Store) -> (i64, SessionKey) {
        let key = SessionKey::new(100, Some(7));
        let session = store
            .ensure_session(key, 100, &super::super::tests::defaults())
            .unwrap();
        store.set_session_codex_thread(key, "native").unwrap();
        let local = store
            .record_turn_started(
                session.id,
                &TurnRequest {
                    session_key: key,
                    from_user_id: 100,
                    prompt: "Work".into(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap();
        store.record_turn_native_thread(local, "native").unwrap();
        store.topic_projection_register(local, 100, key).unwrap();
        (local, key)
    }
    fn store(path: &Path) -> Store {
        Store::open(path, &[100, 101], &super::super::tests::defaults()).unwrap()
    }
    fn control(store: &Store, target: SessionKey) -> i64 {
        let entry = SessionKey::new(100, Some(9));
        let session = store
            .ensure_session(entry, 100, &super::super::tests::defaults())
            .unwrap();
        store
            .set_session_codex_thread(entry, "integrator-native")
            .unwrap();
        let local = store
            .record_turn_started(
                session.id,
                &TurnRequest {
                    session_key: entry,
                    from_user_id: 100,
                    prompt: "Pause that goal".into(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap();
        store
            .record_turn_native_thread(local, "integrator-native")
            .unwrap();
        let selected = store.get_session(target).unwrap().unwrap();
        let doc = json!({"actor":{"local":local},"target_binding":["binding",selected.id,"native"],
            "plan":{"action":"pause"},"attempt":"attempt-1"});
        store.conn.lock().unwrap().execute("INSERT INTO interaction_goal_controls(id,human_id,entry_chat,entry_topic,target_chat,target_topic,phase,doc,instance_id) VALUES('control-1',100,100,9,?1,?2,'claimed',?3,?4)",
            params![target.chat_id,target.thread_id,doc.to_string(),store.instance_id]).unwrap();
        local
    }
    #[test]
    fn retired_foundation_notes_stay_inert_in_the_existing_journal() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (local, key) = execution(&s);
        s.topic_direct_register(local, 100, key).unwrap();
        {
            let conn = s.conn.lock().unwrap();
            for (kind, source) in [
                ("foundation", "foundation:new"),
                ("notice", "foundation:legacy"),
            ] {
                enqueue_on(&conn, local, kind, source, "An archived reading.").unwrap();
            }
        }
        assert!(s.topic_publication_targets().unwrap().is_empty());
        assert!(s.topic_publication_claim(key, 100).unwrap().is_none());
        assert!(
            s.thread_control_notices(100, "native", None).unwrap()["items"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        s.topic_publication_notice(local, "An ordinary operational note.")
            .unwrap();
        assert_eq!(
            s.topic_publication_claim(key, 100).unwrap().unwrap().body,
            "An ordinary operational note."
        );
    }

    #[test]
    fn control_receipt_projects_once_without_target_turn_or_input() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (_, key) = execution(&s);
        let local = control(&s, key);
        // An ordinary direct origin does not turn a secondary control notice
        // into direct target output or bypass projection/surface checks.
        s.topic_direct_register(local, 100, SessionKey::new(100, Some(9)))
            .unwrap();
        let receipt = json!({"goal":{"status":"paused"}});
        assert!(
            s.goal_control_finish(
                100,
                SessionKey::new(100, Some(9)),
                "control-1",
                "attempt-1",
                "acknowledged",
                &receipt
            )
            .unwrap()
        );
        assert!(
            !s.goal_control_finish(
                100,
                SessionKey::new(100, Some(9)),
                "control-1",
                "attempt-1",
                "acknowledged",
                &receipt
            )
            .unwrap()
        );
        assert!(s.topic_publication_claim(key, 101).unwrap().is_none());
        let p = s.topic_publication_claim(key, 100).unwrap().unwrap();
        assert_eq!(p.local_turn, local);
        assert_eq!(p.kind, "control");
        assert!(!p.direct);
        assert!(p.body.contains("goal pause"));
        assert!(!p.body.contains("attempt-1"));
        // Direct registration belongs only to the origin. No target input was added.
        assert!(s.topic_projection_active(local).unwrap());
        let snapshot = s.thread_control_notices(100, "native", None).unwrap();
        assert_eq!(snapshot["schema"], "telecodex.thread-notices/v1");
        assert_eq!(snapshot["items"].as_array().unwrap().len(), 1);
        assert_eq!(snapshot["items"][0]["text"], p.body);
        let cursor = snapshot["cursor"].as_i64().unwrap();
        assert!(snapshot["history"].as_bool().unwrap());
        assert!(
            s.thread_control_notices(100, "native", Some(cursor))
                .unwrap()["items"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            s.thread_control_notices(101, "native", None).unwrap()["available"],
            false
        );
        assert_eq!(
            s.thread_control_notices(100, "other-native", None).unwrap()["available"],
            false
        );
        assert!(s.thread_control_notices(100, "native", Some(-1)).is_err());
        s.topic_publication_parts(p.id, std::slice::from_ref(&p.body))
            .unwrap();
        assert!(s.topic_publication_reserve(p.id, 0).unwrap());
        s.topic_publication_receipt(p.id, 0, Some(10), false)
            .unwrap();
        s.topic_publication_finish(p.id).unwrap();
        assert!(s.topic_publication_claim(key, 100).unwrap().is_none());
        let conn = s.conn.lock().unwrap();
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM turns", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM interaction_instructions", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            0
        );
    }
    #[test]
    fn failed_control_publication_retention_rolls_back_receipt() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (_, key) = execution(&s);
        control(&s, key);
        s.conn.lock().unwrap().execute_batch("CREATE TRIGGER reject_control_notice BEFORE INSERT ON topic_publications WHEN NEW.kind='control' BEGIN SELECT RAISE(ABORT,'test publication retention failure'); END;").unwrap();
        assert!(
            s.goal_control_finish(
                100,
                SessionKey::new(100, Some(9)),
                "control-1",
                "attempt-1",
                "acknowledged",
                &json!({})
            )
            .is_err()
        );
        assert_eq!(
            s.conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT phase FROM interaction_goal_controls WHERE id='control-1'",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
            "claimed"
        );
    }
    #[test]
    fn unselected_secondary_notice_does_not_hold_the_direct_output_lane() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (target_local, key) = execution(&s);
        control(&s, key);
        s.topic_direct_register(target_local, 100, key).unwrap();
        s.goal_control_finish(
            100,
            SessionKey::new(100, Some(9)),
            "control-1",
            "attempt-1",
            "acknowledged",
            &json!({}),
        )
        .unwrap();
        {
            let conn = s.conn.lock().unwrap();
            enqueue_on(
                &conn,
                target_local,
                "native",
                "ordinary-answer",
                "An ordinary direct reply",
            )
            .unwrap();
        }
        let secondary = s.topic_publication_claim(key, 100).unwrap().unwrap();
        assert!(!secondary.direct);
        assert_eq!(secondary.kind, "control");
        s.topic_publication_not_selected(secondary.id).unwrap();
        let direct = s.topic_publication_claim(key, 100).unwrap().unwrap();
        assert!(direct.direct);
        assert_eq!(direct.body, "An ordinary direct reply");
        // Selection for Telegram is independent of whether the local UI may read it.
        assert_eq!(
            s.thread_control_notices(100, "native", None).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let ledger = s.topic_publication_inventory(100).unwrap();
        let notice = ledger["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["id"] == secondary.id)
            .unwrap();
        assert_eq!(notice["phase"], "not_selected");
        assert_eq!(notice["acknowledged_parts"], 0);
    }
    #[test]
    fn actual_collector_retirement_and_restart_publish_outcomes_without_retry() {
        for submitted in [false, true] {
            for restart in [false, true] {
                let file = tempfile::NamedTempFile::new().unwrap();
                let s = store(file.path());
                let (_, key) = execution(&s);
                control(&s, key);
                if submitted {
                    s.conn.lock().unwrap().execute("UPDATE interaction_goal_controls SET phase='submitted' WHERE id='control-1'",[]).unwrap();
                }
                let s = if restart {
                    drop(s);
                    store(file.path())
                } else {
                    s.goal_control_retire_execution(
                        100,
                        SessionKey::new(100, Some(9)),
                        "control-1",
                        "attempt-1",
                    )
                    .unwrap();
                    s
                };
                let notice = s.topic_publication_claim(key, 100).unwrap().unwrap();
                assert!(notice.body.contains(if submitted {
                    "Outcome unknown"
                } else {
                    "Not submitted"
                }));
                assert!(!notice.direct);
                let conn = s.conn.lock().unwrap();
                assert_eq!(
                    conn.query_row("SELECT COUNT(*) FROM turns", [], |r| r.get::<_, i64>(0))
                        .unwrap(),
                    2
                );
                assert_eq!(
                    conn.query_row("SELECT COUNT(*) FROM interaction_instructions", [], |r| r
                        .get::<_, i64>(
                        0
                    ))
                    .unwrap(),
                    0
                );
                assert_eq!(
                    conn.query_row(
                        "SELECT COUNT(*) FROM topic_publications WHERE kind='control'",
                        [],
                        |r| r.get::<_, i64>(0)
                    )
                    .unwrap(),
                    1
                );
            }
        }
    }
    #[test]
    fn control_notice_observes_binding_and_revocation_at_actual_send() {
        for revoke in [false, true] {
            let file = tempfile::NamedTempFile::new().unwrap();
            let s = store(file.path());
            let (_, key) = execution(&s);
            control(&s, key);
            s.goal_control_finish(
                100,
                SessionKey::new(100, Some(9)),
                "control-1",
                "attempt-1",
                "uncertain",
                &json!({}),
            )
            .unwrap();
            let p = s.topic_publication_claim(key, 100).unwrap().unwrap();
            assert!(p.body.contains("Outcome unknown"));
            s.topic_publication_parts(p.id, std::slice::from_ref(&p.body))
                .unwrap();
            if revoke {
                s.conn
                    .lock()
                    .unwrap()
                    .execute("UPDATE users SET allowed=0 WHERE tg_user_id=100", [])
                    .unwrap();
            } else {
                s.set_session_codex_thread(key, "replacement").unwrap();
            }
            assert!(!s.topic_publication_reserve(p.id, 0).unwrap());
            let feed = s.thread_control_notices(100, "native", None).unwrap();
            assert_eq!(feed["available"], false);
            assert!(feed["items"].as_array().unwrap().is_empty());
        }
    }
    #[test]
    fn notice_snapshot_bounds_history_and_delta_cursor_does_not_skip_backlog() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (_, key) = execution(&s);
        control(&s, key);
        s.goal_control_finish(
            100,
            SessionKey::new(100, Some(9)),
            "control-1",
            "attempt-1",
            "acknowledged",
            &json!({}),
        )
        .unwrap();
        {
            let conn = s.conn.lock().unwrap();
            for n in 2..=40 {
                let id = format!("control-{n}");
                conn.execute("INSERT INTO interaction_goal_controls SELECT ?1,human_id,entry_chat,entry_topic,target_chat,target_topic,phase,doc,result,instance_id FROM interaction_goal_controls WHERE id='control-1'",[&id]).unwrap();
                conn.execute("INSERT INTO topic_publications(local_turn,session_id,human_id,kind,source,body,phase,instance_id) SELECT local_turn,session_id,human_id,kind,json_array(?1,'attempt-1','acknowledged'),body,'ready','' FROM topic_publications WHERE kind='control' AND json_extract(source,'$[0]')='control-1'",[&id]).unwrap();
            }
        }
        let snapshot = s.thread_control_notices(100, "native", None).unwrap();
        assert_eq!(snapshot["items"].as_array().unwrap().len(), 32);
        assert_eq!(snapshot["history_truncated"], true);
        assert_eq!(snapshot["cursor"], 40);
        assert_eq!(snapshot["items"][0]["sequence"], 9);
        let first = s.thread_control_notices(100, "native", Some(0)).unwrap();
        assert_eq!(first["has_more"], true);
        assert_eq!(first["cursor"], 32);
        let second = s.thread_control_notices(100, "native", Some(32)).unwrap();
        assert_eq!(second["has_more"], false);
        assert_eq!(second["items"].as_array().unwrap().len(), 8);
        assert_eq!(second["items"][0]["sequence"], 33);
    }
    #[test]
    fn console_notice_stays_with_its_owned_claude_topic_and_generation() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (local, key) = execution(&s);
        let conn = s.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET codex_thread_id=NULL,force_fresh_thread=1 WHERE thread_id=7",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE turns SET execution_harness='claude',execution_generation=
              (SELECT generation FROM conversation_entry_generations WHERE session_id=turns.session_id)
             WHERE id=?1",
            [local],
        ).unwrap();
        drop(conn);
        assert!(
            s.topic_console_output(key, 100, "selected", "Recovered viewer")
                .unwrap()
                .retained()
        );
        assert!(s.topic_publication_claim(key, 101).unwrap().is_none());
        let p = s.topic_publication_claim(key, 100).unwrap().unwrap();
        s.topic_publication_parts(p.id, &[p.body]).unwrap();
        s.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET execution_generation='old' WHERE id=?1",
                [local],
            )
            .unwrap();
        assert!(!s.topic_publication_reserve(p.id, 0).unwrap());
    }

    /// A console answer's coverage declaration is protocol metadata: the
    /// topic shows the answer, never the raw marker.
    #[test]
    fn console_notice_never_publishes_the_coverage_marker() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (local, key) = execution(&s);
        s.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET execution_harness='claude',execution_generation=
                  (SELECT generation FROM conversation_entry_generations WHERE session_id=turns.session_id)
                 WHERE id=?1",
                [local],
            )
            .unwrap();
        let declared = "The helper answered.\n\n<daimon-result>{\"requests\":[\"r\"],\"covered\":[\"c\"],\"completed\":[\"r\"],\"deferred\":[]}</daimon-result>";
        assert!(
            s.topic_console_output(key, 100, "agent-2", declared)
                .unwrap()
                .retained()
        );
        let p = s.topic_publication_claim(key, 100).unwrap().unwrap();
        assert_eq!(p.body, "The helper answered.");
        assert!(!p.body.contains("daimon-result"));
        // A declaration with no answer publishes nothing.
        assert_eq!(
            s.topic_console_output(
                key,
                100,
                "agent-3",
                "\n<daimon-result>{\"requests\":[],\"covered\":[]}</daimon-result>"
            )
            .unwrap(),
            ConsoleReceipt::Empty
        );
        s.topic_publication_notice(local, declared).unwrap();
        let bodies: Vec<String> = s
            .conn
            .lock()
            .unwrap()
            .prepare("SELECT body FROM topic_publications")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(bodies.iter().all(|b| !b.contains("<daimon-result>")));
    }

    /// The console keeps what Gateway did not retain, so the receipt tells a
    /// first retention, a replay of the same source and no retention apart,
    /// with a projected turn and with a turn that was never projected.
    #[test]
    fn console_output_says_whether_gateway_retained_it() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (local, key) = execution(&s);
        let offer = |source: &str| s.topic_console_output(key, 100, source, "Words").unwrap();
        assert_eq!(offer("early"), ConsoleReceipt::Missing);
        s.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET execution_harness='claude',execution_generation=
                  (SELECT generation FROM conversation_entry_generations WHERE session_id=turns.session_id)
                 WHERE id=?1",
                [local],
            )
            .unwrap();
        assert_eq!(offer("early"), ConsoleReceipt::New);
        assert_eq!(offer("early"), ConsoleReceipt::Same);
        s.conn
            .lock()
            .unwrap()
            .execute("DELETE FROM topic_projection_turns", [])
            .unwrap();
        assert_eq!(offer("early"), ConsoleReceipt::Same);
        assert_eq!(offer("later"), ConsoleReceipt::New);
        assert_eq!(offer("later"), ConsoleReceipt::Same);
    }

    #[test]
    fn console_output_publication_records_when_it_was_created() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (local, key) = execution(&s);
        s.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET execution_harness='claude',execution_generation=
                  (SELECT generation FROM conversation_entry_generations WHERE session_id=turns.session_id)
                 WHERE id=?1",
                [local],
            )
            .unwrap();
        let before = chrono::Utc::now() - chrono::Duration::seconds(1);
        assert!(
            s.topic_console_output(key, 100, "timed", "Published outside a turn")
                .unwrap()
                .retained()
        );
        let after = chrono::Utc::now() + chrono::Duration::seconds(1);
        let created: String = s
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT created_at FROM topic_publications WHERE kind='notice' AND source='console:timed'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let created = chrono::DateTime::parse_from_rfc3339(&created).unwrap();
        assert_eq!(created.offset().local_minus_utc(), 0);
        assert!(before <= created && created <= after, "{created}");
        // A retried console output keeps its original creation time.
        s.topic_console_output(key, 100, "timed", "Published outside a turn")
            .unwrap();
        let again: String = s
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT created_at FROM topic_publications WHERE kind='notice' AND source='console:timed'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            chrono::DateTime::parse_from_rfc3339(&again).unwrap(),
            created
        );
    }

    #[test]
    fn pre_native_failure_notice_needs_owner_scope_but_no_native_receipt() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (local, key) = execution(&s);
        // Preparation can fail before ThreadStarted even for an already-bound
        // session. A notice does not claim native output or input acceptance.
        s.conn
            .lock()
            .unwrap()
            .execute("UPDATE turns SET native_thread_id=NULL WHERE id=?", [local])
            .unwrap();
        s.topic_direct_register(local, 100, key).unwrap();
        s.topic_publication_notice(local, "Native preparation unavailable")
            .unwrap();
        assert!(s.topic_publication_claim(key, 101).unwrap().is_none());
        let p = s.topic_publication_claim(key, 100).unwrap().unwrap();
        s.topic_publication_parts(p.id, &[p.body]).unwrap();
        s.conn
            .lock()
            .unwrap()
            .execute("UPDATE users SET allowed=0 WHERE tg_user_id=100", [])
            .unwrap();
        assert!(!s.topic_publication_reserve(p.id, 0).unwrap());
        s.conn
            .lock()
            .unwrap()
            .execute("UPDATE users SET allowed=1 WHERE tg_user_id=100", [])
            .unwrap();
        assert!(s.topic_publication_reserve(p.id, 0).unwrap());
        s.topic_publication_receipt(p.id, 0, Some(900), false)
            .unwrap();
        s.topic_publication_finish(p.id).unwrap();
    }
    #[test]
    fn topic_publication_identity_order_parts_and_unknown_ack_survive_restart() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (local, key) = execution(&s);
        let text = "Answer\n<daimon-result>{\"requests\":[],\"covered\":[]}</daimon-result>";
        for _ in 0..2 {
            s.record_native_message(local, "native", "turn", "A", Some("final_answer"), text)
                .unwrap();
        }
        s.record_native_message(
            local,
            "native",
            "turn",
            "B",
            Some("commentary"),
            "Another item",
        )
        .unwrap();
        let a = s.topic_publication_claim(key, 100).unwrap().unwrap();
        assert_eq!(a.body, "Answer");
        assert!(s.topic_publication_claim(key, 100).unwrap().is_none());
        let parts = s
            .topic_publication_parts(a.id, &["One".into(), "Two".into()])
            .unwrap();
        assert_eq!(parts.len(), 2);
        assert!(s.topic_publication_reserve(a.id, 0).unwrap());
        s.topic_publication_receipt(a.id, 0, Some(901), false)
            .unwrap();
        assert!(s.topic_publication_reserve(a.id, 1).unwrap());
        drop(s); // Accepted send with no receipt: never replay its second part.
        let s = store(file.path());
        let b = s.topic_publication_claim(key, 100).unwrap().unwrap();
        assert_ne!(a.id, b.id);
        let inventory = s.topic_publication_inventory(100).unwrap();
        let rows = inventory["items"].as_array().unwrap();
        let old = rows.iter().find(|row| row["id"] == a.id).unwrap();
        assert_eq!(old["phase"], "uncertain");
        assert_eq!(old["acknowledged_parts"], 1);
        assert!(
            s.topic_publication_inventory(101).unwrap()["items"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(!s.topic_publication_reserve(a.id, 1).unwrap());
    }

    #[test]
    fn topic_receipt_without_reply_mapping_commit_stays_uncertain() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (local, key) = execution(&s);
        s.record_native_message(
            local,
            "native",
            "turn",
            "result",
            Some("final_answer"),
            "Retained answer",
        )
        .unwrap();
        let publication = s.topic_publication_claim(key, 100).unwrap().unwrap();
        s.topic_publication_parts(publication.id, &[publication.body])
            .unwrap();
        assert!(s.topic_publication_reserve(publication.id, 0).unwrap());
        s.conn
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER fixture_mapping_failure BEFORE INSERT ON handoff_messages
             BEGIN SELECT RAISE(ABORT, 'synthetic reply mapping write failure'); END;",
            )
            .unwrap();
        assert!(
            s.topic_publication_receipt(publication.id, 0, Some(901), false)
                .is_err()
        );
        drop(s);

        let s = store(file.path());
        let inventory = s.topic_publication_inventory(100).unwrap();
        let item = &inventory["items"][0];
        assert_eq!(item["id"], publication.id);
        assert_eq!(item["phase"], "uncertain");
        assert_eq!(item["acknowledged_parts"], 0);
        assert!(s.topic_publication_claim(key, 100).unwrap().is_none());
    }
    #[test]
    fn topic_publication_known_unsent_and_acknowledged_prefix_resume_without_reformat() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (local, key) = execution(&s);
        s.record_native_message(local, "native", "turn", "A", None, "Whole answer")
            .unwrap();
        let a = s.topic_publication_claim(key, 100).unwrap().unwrap();
        s.topic_publication_parts(a.id, &["First".into(), "Second".into()])
            .unwrap();
        assert!(s.topic_publication_reserve(a.id, 0).unwrap());
        s.topic_publication_receipt(a.id, 0, Some(900), false)
            .unwrap();
        drop(s); // No attempt for part 1; continuing publication is not work replay.
        let s = store(file.path());
        let restored = s.topic_publication_claim(key, 100).unwrap().unwrap();
        assert_eq!(restored.id, a.id);
        assert_eq!(
            s.topic_publication_parts(a.id, &["Changed renderer".into()])
                .unwrap(),
            vec![(1, "Second".into())]
        );
        assert!(s.topic_publication_reserve(a.id, 1).unwrap());
        s.topic_publication_retry(a.id, 1).unwrap(); // An explicit rejection can retry.
        let retry = s.topic_publication_claim(key, 100).unwrap().unwrap();
        assert_eq!(retry.id, a.id);
        assert!(s.topic_publication_reserve(a.id, 1).unwrap());
        s.topic_publication_receipt(a.id, 1, Some(901), false)
            .unwrap();
        s.topic_publication_finish(a.id).unwrap();
        assert!(s.topic_publication_claim(key, 100).unwrap().is_none());
        assert_eq!(
            s.topic_publication_inventory(100).unwrap()["items"][0]["phase"],
            "sent"
        );
    }
    #[test]
    fn topic_publication_rechecks_destination_owner_and_native_binding_before_attempt() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (local, key) = execution(&s);
        assert!(s.topic_projection_register(local, 101, key).is_err());
        s.record_native_message(local, "native", "turn", "A", None, "Answer")
            .unwrap();
        let a = s.topic_publication_claim(key, 100).unwrap().unwrap();
        s.topic_publication_parts(a.id, &[a.body]).unwrap();
        s.set_session_codex_thread(key, "renewed").unwrap();
        assert!(!s.topic_publication_reserve(a.id, 0).unwrap());
        s.topic_publication_finish(a.id).unwrap();
        assert_eq!(
            s.topic_publication_inventory(100).unwrap()["items"][0]["phase"],
            "retired"
        );
        s.record_native_message(local, "native", "turn", "B", None, "Old output")
            .unwrap();
        assert!(s.topic_publication_claim(key, 100).unwrap().is_none());
    }
    #[test]
    fn topic_publication_input_echo_is_accepted_only_once_and_precedes_native_answer() {
        use crate::interaction::{RequestRelation, ReturnRoute, SourceInput, TransportPhase as P};
        let file = tempfile::NamedTempFile::new().unwrap();
        let s = store(file.path());
        let (local, key) = execution(&s);
        let session = s.get_session(key).unwrap().unwrap();
        let (source, _) = s
            .interaction_admit(
                &SourceInput {
                    telegram_files: vec![],
                    telegram_album_members: Vec::new(),
                    tribu_source: None,
                    transcription: None,
                    channel: "telegram:bot".into(),
                    event_id: "10".into(),
                    update_id: Some(10),
                    human_id: 100,
                    target_sessions: vec![session.id],
                    origin: ReturnRoute {
                        chat_id: 100,
                        thread_id: 1,
                        message_id: Some(10),
                    },
                    text: "Exact routed text\n<daimon-result>{\"requests\":[],\"covered\":[]}</daimon-result>".into(),
                },
                key,
                RequestRelation::New,
            )
            .unwrap();
        assert!(
            s.topic_publication_inventory(100).unwrap()["items"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        s.interaction_transport(&source.id, 100, local, P::Submitting, None)
            .unwrap();
        for _ in 0..2 {
            s.interaction_transport(&source.id, 100, local, P::Accepted, Some("turn"))
                .unwrap();
        }
        s.record_native_message(local, "native", "turn", "A", Some("final_answer"), "Answer")
            .unwrap();
        let first = s.topic_publication_claim(key, 100).unwrap().unwrap();
        assert!(first.body.ends_with("</daimon-result>")); // Human quotation stays source data.
        assert!(
            first
                .body
                .contains("Human message · via integrator\n\nExact routed text")
        );
        assert_eq!(
            s.topic_publication_inventory(100).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
}
