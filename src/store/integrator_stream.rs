//! One per-human integrator stream: every original, reply and status that
//! reaches a topic by any path, recorded at ingest time.
//!
//! The stream has a single writer: SQLite triggers on the source tables that
//! already hold each original, reply and status. No Rust code path inserts
//! into `integrator_stream`, so a Telegram, web, Holodeck, voice,
//! session, goal or console path cannot bypass it; each event commits in the
//! same transaction as the row that caused it. Per-topic stores remain the
//! sources; the stream is the integrating conversation's ordered view of them.
//!
//! `STREAM_SOURCES` registers every source table with its triggers and
//! `STREAM_EXCLUSIONS` names, with a reason, every other table that looks
//! like conversation content. The tests fail when a registered trigger is
//! missing or when a new table with a human and a text or status column is
//! neither registered nor excluded. See docs/gateway-client-api-v1.md.
use super::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Bound of the column `text` of an event; one that fills it is whole in the
/// column `whole`, and whoever reads the event is given that one.
pub(crate) const TEXT_BOUND: usize = 4000;
/// Largest page one read returns.
pub(crate) const PAGE_BOUND: i64 = 256;
const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ','now')";

/// Topic publication kinds that are derived projections of an original or a
/// reply the stream already records from its source table (native items,
/// entry progress, input echoes and portable exchange copies).
pub(crate) const DERIVED_PUBLICATION_KINDS: &str = "'native','entry_progress','input','entry_input',\
'portable_topic_original','portable_entry_original','portable_topic_exchange','portable_entry_exchange'";

/// A table that holds originals, replies or statuses, and its stream triggers.
pub(crate) struct StreamSource {
    pub table: &'static str,
    pub triggers: &'static [&'static str],
}

pub(crate) const STREAM_SOURCES: &[StreamSource] = &[
    StreamSource {
        table: "interaction_sources",
        triggers: &[
            "integrator_stream_interaction_sources_insert",
            "integrator_stream_interaction_sources_targets",
        ],
    },
    StreamSource {
        table: "conversation_inputs",
        triggers: &[
            "integrator_stream_conversation_inputs_insert",
            "integrator_stream_conversation_inputs_update",
        ],
    },
    StreamSource {
        table: "interaction_instructions",
        triggers: &[
            "integrator_stream_interaction_instructions_insert",
            "integrator_stream_interaction_instructions_update",
            "integrator_stream_interaction_instructions_native_accepted",
        ],
    },
    StreamSource {
        table: "native_input_receipts",
        triggers: &["integrator_stream_native_input_receipts_insert"],
    },
    StreamSource {
        table: "interaction_native_messages",
        triggers: &["integrator_stream_interaction_native_messages_final"],
    },
    StreamSource {
        table: "interaction_results",
        triggers: &["integrator_stream_interaction_results_insert"],
    },
    StreamSource {
        table: "turns",
        triggers: &[
            "integrator_stream_turns_insert",
            "integrator_stream_turns_update",
            "integrator_stream_turns_reply_insert",
            "integrator_stream_turns_reply_update",
        ],
    },
    StreamSource {
        table: "topic_publications",
        triggers: &["integrator_stream_topic_publications_insert"],
    },
    StreamSource {
        table: "interaction_session_requests",
        triggers: &[
            "integrator_stream_interaction_session_requests_insert",
            "integrator_stream_interaction_session_requests_update",
        ],
    },
    StreamSource {
        table: "interaction_voice_inputs",
        triggers: &[
            "integrator_stream_interaction_voice_inputs_insert",
            "integrator_stream_interaction_voice_inputs_update",
        ],
    },
    StreamSource {
        table: "interaction_goal_controls",
        triggers: &[
            "integrator_stream_interaction_goal_controls_insert",
            "integrator_stream_interaction_goal_controls_update",
        ],
    },
    StreamSource {
        table: "gateway_goals",
        triggers: &[
            "integrator_stream_gateway_goals_insert",
            "integrator_stream_gateway_goals_update",
            "integrator_stream_gateway_goals_delete",
        ],
    },
    StreamSource {
        table: "goal_retries",
        triggers: &[
            "integrator_stream_goal_retries_insert",
            "integrator_stream_goal_retries_update",
        ],
    },
    StreamSource {
        table: "general_deliveries",
        triggers: &[
            "integrator_stream_general_deliveries_insert",
            "integrator_stream_general_deliveries_update",
        ],
    },
    StreamSource {
        table: "human_interactions",
        triggers: &[
            "integrator_stream_human_interactions_insert",
            "integrator_stream_human_interactions_update",
        ],
    },
    StreamSource {
        table: "interaction_deliveries",
        triggers: &[
            "integrator_stream_interaction_deliveries_insert",
            "integrator_stream_interaction_deliveries_update",
        ],
    },
    StreamSource {
        table: "interaction_matrix_requests",
        triggers: &[
            "integrator_stream_interaction_matrix_requests_insert",
            "integrator_stream_interaction_matrix_requests_update",
        ],
    },
    StreamSource {
        table: "interaction_clarifications",
        triggers: &[
            "integrator_stream_interaction_clarifications_insert",
            "integrator_stream_interaction_clarifications_update",
        ],
    },
    StreamSource {
        table: "audit_log",
        triggers: &["integrator_stream_original_notices_insert"],
    },
];

/// Tables with a human and a text or status column that are deliberately not
/// stream sources. Each reason names where the human-visible content is
/// recorded instead, or why the table is not conversation content.
#[cfg(test)]
pub(crate) const STREAM_EXCLUSIONS: &[(&str, &str)] = &[
    ("integrator_stream", "the stream itself"),
    (
        "engine_flag_returns",
        "returns from another engine (core M4); each is handed to a native turn, whose prompt and answer reach the stream through turns",
    ),
    (
        "engine_flag_return_refusals",
        "why a route refused a retained return (core M4); the return itself is excluded above",
    ),
    (
        "general_quota_refusals",
        "quota continuation ledger of a Claude-served general; its prompt is the original the stream records from its source, the refused turn's status comes from turns and the human-visible notice is a topic publication",
    ),
    (
        "merge_operations",
        "ledger of the retired topic merge; nothing writes it any more",
    ),
    (
        "stop_operations",
        "operational Stop ledger read by the Stop status surface; it holds no original, reply or topic status",
    ),
    (
        "interaction_creations",
        "topic creation workflow; the creating original is an interaction_sources or conversation_inputs row and the new topic's work enters as instructions and turns",
    ),
    (
        "interaction_observer_attempts",
        "derived observer summaries over native history, never an original or reply",
    ),
    (
        "interaction_artifacts",
        "artifact file registry; the human-visible artifact message is the topic_publications 'artifact' row",
    ),
    (
        "interaction_artifact_jobs",
        "artifact upload jobs; the human-visible artifact message is the topic_publications 'artifact' row",
    ),
    (
        "interaction_workflows",
        "workflow step ledger; each step is admitted as an interaction_sources row (channel local-session)",
    ),
    (
        "interaction_handoff_clarifications",
        "binds a handoff question to its answer, which is a conversation_inputs original",
    ),
    (
        "distribution_jobs",
        "outbound Matrix distribution transport, not topic content",
    ),
    (
        "topic_workspace_migrations",
        "operational workspace migration ledger",
    ),
    (
        "claude_continuity_seeds",
        "internal native continuity context, never shown to the paired human",
    ),
    (
        "late_original_packets",
        "the packet is admitted as an interaction_sources row (channel local-late-originals)",
    ),
    ("provider_fallbacks", "operational provider fallback state"),
    (
        "team_tasks",
        "tasks of the retired team board; nothing writes them any more",
    ),
];

/// One stream event projected from one source row. The same projection is the
/// trigger body (with NEW the inserted or updated row and the trigger time)
/// and, for events marked with a historical time, the backfill of rows that
/// existed before the stream (with NEW the existing row).
struct Event {
    trigger: &'static str,
    table: &'static str,
    /// "INSERT", "UPDATE", "UPDATE OF phase" or "DELETE".
    on: &'static str,
    when: &'static str,
    /// Column holding the row's JSON document, read only when valid.
    doc_col: &'static str,
    /// Row alias used by the projection: NEW, or OLD for a delete.
    row: &'static str,
    human: &'static str,
    session: &'static str,
    kind: &'static str,
    key: &'static str,
    text: &'static str,
    doc: &'static str,
    /// Document of the app's original that the event is of: it names what was
    /// uploaded with it (`doc.files`) and the client it was written from
    /// (`doc.client`). Empty for any other event.
    original: &'static str,
    /// Historical time of an existing row; None when this event is not backfilled.
    history: Option<&'static str>,
    backfill_where: &'static str,
    /// Statement run before the insert (merging a result into its reply).
    before: &'static str,
    /// Extra condition on the projected event "e".
    unless: &'static str,
}

const SESSION_OF_TURN: &str = "(SELECT session_id FROM turns WHERE id=NEW.local_turn)";
const HUMAN_OF_TURN: &str = "(SELECT from_user_id FROM turns WHERE id=NEW.local_turn)";
const NATIVE_KEY: &str = "NEW.native_thread||':'||NEW.native_turn||':'||NEW.item_id";

const fn event(trigger: &'static str, table: &'static str, on: &'static str) -> Event {
    Event {
        trigger,
        table,
        on,
        when: "",
        doc_col: "doc",
        row: "NEW",
        human: "NEW.human_id",
        session: "NULL",
        kind: "'status'",
        key: "",
        text: "NULL",
        doc: "NULL",
        original: "",
        history: None,
        backfill_where: "1",
        before: "",
        unless: "",
    }
}

const EVENTS: &[Event] = &[
    // Originals from every channel: Telegram, web/Holodeck/voice Conversation
    // routing, local sessions and their results, late packets, goal and
    // rollout continuations. The channel tells a human original from an
    // authored one.
    Event {
        session: "json_extract({doc},'$.target_sessions[0]')",
        kind: "'original'",
        key: "NEW.id",
        text: "json_extract({doc},'$.text')",
        doc: "json_object('channel',NEW.channel,'role',CASE WHEN json_type({doc},'$.tribu_source')='object' THEN 'peer' \
              WHEN NEW.channel LIKE 'telegram:%' OR NEW.channel='conversation' THEN 'human' ELSE 'authored' END,\
              'input_id',NEW.id,'event_id',NEW.event_id,'update_id',NEW.update_id,\
              'target_sessions',json(COALESCE(json_extract({doc},'$.target_sessions'),'[]')),\
              'origin',json_object('chat_id',NEW.origin_chat,'thread_id',NEW.origin_thread,'message_id',NEW.origin_message),\
              'voice',json(CASE WHEN json_type({doc},'$.transcription')='object' THEN 'true' ELSE 'false' END),\
              'conversation_input',CASE WHEN NEW.channel='conversation' THEN NEW.event_id END)",
        original: "(SELECT c.doc FROM conversation_inputs c WHERE NEW.channel='conversation' AND c.id=NEW.event_id AND json_valid(c.doc))",
        history: Some("NEW.created_at"),
        ..event(
            "integrator_stream_interaction_sources_insert",
            "interaction_sources",
            "INSERT",
        )
    },
    // A direct parent's destinations are frozen after its receipt: the
    // original keeps its place in the stream and gains its topic.
    Event {
        when: "json_extract({doc},'$.target_sessions') IS NOT json_extract({olddoc},'$.target_sessions')",
        before: "UPDATE integrator_stream SET session_id=json_extract({doc},'$.target_sessions[0]'),\
                 doc=json_set(doc,'$.target_sessions',json(COALESCE(json_extract({doc},'$.target_sessions'),'[]')))\
                 WHERE source='interaction_sources' AND kind='original' AND source_key=NEW.id;",
        human: "NULL",
        key: "NULL",
        ..event(
            "integrator_stream_interaction_sources_targets",
            "interaction_sources",
            "UPDATE OF doc",
        )
    },
    // The integrating conversation's own originals (web, Holodeck, voice).
    Event {
        session: "NEW.session_id",
        kind: "'original'",
        key: "NEW.id",
        text: "json_extract({doc},'$.text')",
        doc: "json_object('channel','conversation','role',CASE WHEN json_type({doc},'$.tribu_source')='object' \
              OR json_type({doc},'$.private_matrix_origin')='object' OR NEW.phase LIKE 'matrix_%' THEN 'peer' ELSE 'human' END,\
              'input_id',NEW.id,'phase',NEW.phase,'native_thread',NEW.native_thread,'local_turn',NEW.local_turn,\
              'voice',json(CASE WHEN json_type({doc},'$.voice')='object' THEN 'true' ELSE 'false' END),\
              'foreground_dialogue',json_extract({doc},'$.foreground_dialogue'),\
              'reply_to',json_extract({doc},'$.reply.source'))",
        original: "{doc}",
        history: Some("NEW.created_at"),
        ..event(
            "integrator_stream_conversation_inputs_insert",
            "conversation_inputs",
            "INSERT",
        )
    },
    // Each phase of a Conversation original; a voice transcript arrives with
    // its phase change and is carried as the event text. It names the files
    // too: a client that shows the words where they came opens them there.
    Event {
        when: "NEW.phase IS NOT OLD.phase OR json_extract({doc},'$.text') IS NOT json_extract({olddoc},'$.text')",
        session: "NEW.session_id",
        key: "NEW.id||':'||NEW.phase",
        text: "CASE WHEN json_extract({doc},'$.text') IS NOT json_extract({olddoc},'$.text') THEN json_extract({doc},'$.text') END",
        doc: "json_object('input_id',NEW.id,'phase',NEW.phase,'previous',OLD.phase,'local_turn',NEW.local_turn,\
              'retired',NEW.retired,'routing',json(json_extract({doc},'$.routing')),\
              'focus_session',json_extract({doc},'$.focus.session'))",
        original: "CASE WHEN json_extract({doc},'$.text') IS NOT json_extract({olddoc},'$.text') THEN {doc} END",
        ..event(
            "integrator_stream_conversation_inputs_update",
            "conversation_inputs",
            "UPDATE OF phase,doc",
        )
    },
    // Routing of an original to a topic and each transport phase there.
    Event {
        human: "COALESCE(json_extract({doc},'$.human_id'),(SELECT creator_user_id FROM sessions WHERE id=NEW.session_id))",
        session: "NEW.session_id",
        key: "NEW.id||':'||NEW.phase",
        doc: "json_object('input_id',NEW.input_id,'instruction',NEW.id,'phase',NEW.phase,'sequence',NEW.sequence,\
              'local_turn',json_extract({doc},'$.local_turn'),'native_turn',json_extract({doc},'$.native_turn'),\
              'relation',json_extract({doc},'$.relation.kind'),\
              'requests',json(COALESCE(json_extract({doc},'$.requests'),'[]')))",
        history: Some("(SELECT s.created_at FROM interaction_sources s WHERE s.id=NEW.input_id)"),
        ..event(
            "integrator_stream_interaction_instructions_insert",
            "interaction_instructions",
            "INSERT",
        )
    },
    Event {
        when: "NEW.phase IS NOT OLD.phase",
        human: "COALESCE(json_extract({doc},'$.human_id'),(SELECT creator_user_id FROM sessions WHERE id=NEW.session_id))",
        session: "NEW.session_id",
        key: "NEW.id||':'||NEW.phase",
        doc: "json_object('input_id',NEW.input_id,'instruction',NEW.id,'phase',NEW.phase,'sequence',NEW.sequence,\
              'local_turn',json_extract({doc},'$.local_turn'),'native_turn',json_extract({doc},'$.native_turn'),\
              'relation',json_extract({doc},'$.relation.kind'),\
              'requests',json(COALESCE(json_extract({doc},'$.requests'),'[]')))",
        ..event(
            "integrator_stream_interaction_instructions_update",
            "interaction_instructions",
            "UPDATE OF phase",
        )
    },
    // The selected harness natively accepted a routed or direct original:
    // the model has it and is preparing its reply (any harness).
    Event {
        when: "json_extract({doc},'$.native_input_accepted')=1 AND coalesce(json_extract({olddoc},'$.native_input_accepted'),0)=0",
        human: "COALESCE(json_extract({doc},'$.human_id'),(SELECT creator_user_id FROM sessions WHERE id=NEW.session_id))",
        session: "NEW.session_id",
        key: "NEW.id||':native_accepted'",
        doc: "json_object('input_id',NEW.input_id,'instruction',NEW.id,'phase',NEW.phase,'native_accepted',json('true'),\
              'local_turn',json_extract({doc},'$.local_turn'))",
        ..event(
            "integrator_stream_interaction_instructions_native_accepted",
            "interaction_instructions",
            "UPDATE OF doc",
        )
    },
    // Codex natively accepted a Telegram original (its native input receipt).
    Event {
        human: "(SELECT json_extract(i.payload_json,'$.message.from.id') FROM incoming_updates i WHERE i.update_id=NEW.update_id AND json_valid(i.payload_json))",
        session: "(SELECT t.session_id FROM incoming_updates i JOIN turns t ON t.id=i.turn_id WHERE i.update_id=NEW.update_id)",
        key: "NEW.update_id||':native_accepted'",
        doc: "json_object('update_id',NEW.update_id,'native_accepted',json('true'),\
              'local_turn',(SELECT turn_id FROM incoming_updates WHERE update_id=NEW.update_id))",
        ..event(
            "integrator_stream_native_input_receipts_insert",
            "native_input_receipts",
            "INSERT",
        )
    },
    // A native final answer, in every topic and in the integrating
    // conversation. Commentary progress stays in its per-topic store.
    Event {
        when: "NEW.phase='final_answer'",
        human: HUMAN_OF_TURN,
        session: SESSION_OF_TURN,
        kind: "'reply'",
        key: NATIVE_KEY,
        text: "NEW.text",
        doc: "json_patch(json_object('local_turn',NEW.local_turn,'native_thread',NEW.native_thread,'native_turn',NEW.native_turn,\
              'item',NEW.item_id,'harness',(SELECT execution_harness FROM turns WHERE id=NEW.local_turn),\
              'internal',json(CASE WHEN NEW.internal_handoff=1 THEN 'true' ELSE 'false' END),\
              'result',(SELECT r.id FROM interaction_results r WHERE r.native_thread=NEW.native_thread AND r.native_turn=NEW.native_turn AND r.item_id=NEW.item_id),\
              'claim',json((SELECT CASE WHEN json_valid(r.claim) THEN r.claim END FROM interaction_results r WHERE r.native_thread=NEW.native_thread AND r.native_turn=NEW.native_turn AND r.item_id=NEW.item_id))),\
              json_object('asked_by',json((SELECT asked_by FROM turns WHERE id=NEW.local_turn))))",
        history: Some("NEW.observed_at"),
        backfill_where: "NEW.phase='final_answer'",
        unless: " AND NOT EXISTS(SELECT 1 FROM integrator_stream x WHERE x.kind='reply' AND x.source='interaction_results' AND x.source_key=e.source_key)\
                  AND NOT EXISTS(SELECT 1 FROM integrator_stream x WHERE x.kind='reply' AND x.source='turns' AND x.source_key=CAST(NEW.local_turn AS TEXT))",
        ..event(
            "integrator_stream_interaction_native_messages_final",
            "interaction_native_messages",
            "INSERT",
        )
    },
    // A recorded result (native final reply or live correction). When its
    // native final item is already in the stream, the result and its claim
    // join that reply; otherwise the result is the reply.
    Event {
        before: "UPDATE integrator_stream SET doc=json_set(doc,'$.result',NEW.id,'$.claim',json(CASE WHEN json_valid(NEW.claim) THEN NEW.claim END))\
                 WHERE source='interaction_native_messages' AND kind='reply' AND source_key=NEW.native_thread||':'||NEW.native_turn||':'||NEW.item_id;",
        doc_col: "claim",
        human: HUMAN_OF_TURN,
        session: SESSION_OF_TURN,
        kind: "'reply'",
        key: NATIVE_KEY,
        text: "NEW.body",
        doc: "json_object('local_turn',NEW.local_turn,'native_thread',NEW.native_thread,'native_turn',NEW.native_turn,\
              'item',NEW.item_id,'harness',(SELECT execution_harness FROM turns WHERE id=NEW.local_turn),\
              'correction',json(CASE WHEN NEW.item_id LIKE 'claude-correction:%' THEN 'true' ELSE 'false' END),\
              'result',NEW.id,'claim',json({doc}))",
        history: Some(
            "(SELECT COALESCE(completed_at,started_at) FROM turns WHERE id=NEW.local_turn)",
        ),
        backfill_where: "NOT EXISTS(SELECT 1 FROM interaction_native_messages m WHERE m.native_thread=NEW.native_thread \
                         AND m.native_turn=NEW.native_turn AND m.item_id=NEW.item_id AND m.phase='final_answer')",
        unless: " AND NOT EXISTS(SELECT 1 FROM integrator_stream x WHERE x.kind='reply' AND x.source='interaction_native_messages' AND x.source_key=e.source_key)\
                  AND NOT EXISTS(SELECT 1 FROM integrator_stream x WHERE x.kind='reply' AND x.source='turns' AND x.source_key=CAST(NEW.local_turn AS TEXT))",
        ..event(
            "integrator_stream_interaction_results_insert",
            "interaction_results",
            "INSERT",
        )
    },
    // Each status of a local turn (running, completed, failed, ...).
    Event {
        human: "NEW.from_user_id",
        session: "NEW.session_id",
        key: "NEW.id||':'||NEW.status",
        doc: "json_object('local_turn',NEW.id,'status',NEW.status,'harness',NEW.execution_harness)",
        history: Some("COALESCE(NEW.completed_at,NEW.started_at)"),
        ..event("integrator_stream_turns_insert", "turns", "INSERT")
    },
    Event {
        when: "NEW.status IS NOT OLD.status",
        human: "NEW.from_user_id",
        session: "NEW.session_id",
        key: "NEW.id||':'||NEW.status",
        doc: "json_object('local_turn',NEW.id,'status',NEW.status,'harness',NEW.execution_harness)",
        ..event(
            "integrator_stream_turns_update",
            "turns",
            "UPDATE OF status",
        )
    },
    // A completed turn's assistant text when no native final item or result
    // carries its reply (turns recorded before native items existed).
    Event {
        when: "NEW.status='completed' AND COALESCE(NEW.assistant_text,'')!=''",
        human: "NEW.from_user_id",
        session: "NEW.session_id",
        kind: "'reply'",
        key: "CAST(NEW.id AS TEXT)",
        text: "NEW.assistant_text",
        doc: "json_patch(json_object('local_turn',NEW.id,'harness',NEW.execution_harness,'native_thread',NEW.native_thread_id),\
              json_object('asked_by',json(NEW.asked_by)))",
        history: Some("COALESCE(NEW.completed_at,NEW.started_at)"),
        backfill_where: "NEW.status='completed' AND COALESCE(NEW.assistant_text,'')!=''\
                         AND NOT EXISTS(SELECT 1 FROM interaction_native_messages m WHERE m.local_turn=NEW.id AND m.phase='final_answer')\
                         AND NOT EXISTS(SELECT 1 FROM interaction_results r WHERE r.local_turn=NEW.id)",
        unless: " AND NOT EXISTS(SELECT 1 FROM interaction_native_messages m WHERE m.local_turn=NEW.id AND m.phase='final_answer')\
                  AND NOT EXISTS(SELECT 1 FROM interaction_results r WHERE r.local_turn=NEW.id)",
        ..event("integrator_stream_turns_reply_insert", "turns", "INSERT")
    },
    Event {
        when: "NEW.status='completed' AND OLD.status IS NOT 'completed' AND COALESCE(NEW.assistant_text,'')!=''",
        human: "NEW.from_user_id",
        session: "NEW.session_id",
        kind: "'reply'",
        key: "CAST(NEW.id AS TEXT)",
        text: "NEW.assistant_text",
        doc: "json_object('local_turn',NEW.id,'harness',NEW.execution_harness,'native_thread',NEW.native_thread_id)",
        unless: " AND NOT EXISTS(SELECT 1 FROM interaction_native_messages m WHERE m.local_turn=NEW.id AND m.phase='final_answer')\
                  AND NOT EXISTS(SELECT 1 FROM interaction_results r WHERE r.local_turn=NEW.id)",
        ..event(
            "integrator_stream_turns_reply_update",
            "turns",
            "UPDATE OF status",
        )
    },
    // Console replies, notices, handoff results and statuses, artifacts,
    // quota and failure notices, controls. Derived projections are skipped.
    Event {
        when: "NEW.kind NOT IN (DERIVED)",
        session: "NEW.session_id",
        kind: "CASE WHEN NEW.kind IN ('control','task_control','foundation','handoff_request','handoff_running',\
               'handoff_acknowledgement','portable_handoff_input','portable_report_request','claude_quota_notice',\
               'turn_failure_notice') THEN 'status' ELSE 'reply' END",
        key: "CAST(NEW.id AS TEXT)",
        text: "NEW.body",
        doc: "json_object('publication',NEW.id,'kind',NEW.kind,'source',substr(NEW.source,1,256),'local_turn',NEW.local_turn,\
              'console',json(CASE WHEN NEW.source LIKE 'console:%' THEN 'true' ELSE 'false' END))",
        history: Some(
            "(SELECT COALESCE(completed_at,started_at) FROM turns WHERE id=NEW.local_turn)",
        ),
        backfill_where: "NEW.kind NOT IN (DERIVED)",
        ..event(
            "integrator_stream_topic_publications_insert",
            "topic_publications",
            "INSERT",
        )
    },
    // A session request between topics and each of its phases.
    Event {
        session: "(SELECT id FROM sessions WHERE chat_id=NEW.caller_chat AND thread_id=NEW.caller_topic ORDER BY id LIMIT 1)",
        key: "NEW.id||':'||NEW.phase",
        doc: "json_object('request',NEW.id,'phase',NEW.phase,'parent_instruction',NEW.parent_instruction,\
              'target_instruction',NEW.target_instruction)",
        history: Some(
            "(SELECT s.created_at FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id WHERE i.id=NEW.target_instruction)",
        ),
        ..event(
            "integrator_stream_interaction_session_requests_insert",
            "interaction_session_requests",
            "INSERT",
        )
    },
    Event {
        when: "NEW.phase IS NOT OLD.phase",
        session: "(SELECT id FROM sessions WHERE chat_id=NEW.caller_chat AND thread_id=NEW.caller_topic ORDER BY id LIMIT 1)",
        key: "NEW.id||':'||NEW.phase",
        doc: "json_object('request',NEW.id,'phase',NEW.phase,'parent_instruction',NEW.parent_instruction,\
              'target_instruction',NEW.target_instruction)",
        ..event(
            "integrator_stream_interaction_session_requests_update",
            "interaction_session_requests",
            "UPDATE OF phase",
        )
    },
    // A Telegram voice original: preparation, committed transcript, retirement.
    Event {
        session: "NEW.session_id",
        key: "NEW.update_id||':'||NEW.phase",
        text: "CASE WHEN NEW.phase='committed' THEN NEW.text END",
        doc: "json_object('update_id',NEW.update_id,'phase',NEW.phase,'voice',json('true'))",
        history: Some("(SELECT updated_at FROM incoming_updates WHERE update_id=NEW.update_id)"),
        ..event(
            "integrator_stream_interaction_voice_inputs_insert",
            "interaction_voice_inputs",
            "INSERT",
        )
    },
    Event {
        when: "NEW.phase IS NOT OLD.phase",
        session: "NEW.session_id",
        key: "NEW.update_id||':'||NEW.phase",
        text: "CASE WHEN NEW.phase='committed' THEN NEW.text END",
        doc: "json_object('update_id',NEW.update_id,'phase',NEW.phase,'voice',json('true'))",
        ..event(
            "integrator_stream_interaction_voice_inputs_update",
            "interaction_voice_inputs",
            "UPDATE OF phase",
        )
    },
    // Native goal controls and each of their phases.
    Event {
        session: "(SELECT id FROM sessions WHERE chat_id=NEW.target_chat AND thread_id=NEW.target_topic ORDER BY id LIMIT 1)",
        key: "NEW.id||':'||NEW.phase",
        doc: "json_object('control',NEW.id,'phase',NEW.phase,'action',json_extract({doc},'$.action'),\
              'entry',json_object('chat_id',NEW.entry_chat,'thread_id',NEW.entry_topic))",
        history: Some(
            "(SELECT max(recorded_at) FROM goal_control_attempt_receipts WHERE control_id=NEW.id)",
        ),
        ..event(
            "integrator_stream_interaction_goal_controls_insert",
            "interaction_goal_controls",
            "INSERT",
        )
    },
    Event {
        when: "NEW.phase IS NOT OLD.phase",
        session: "(SELECT id FROM sessions WHERE chat_id=NEW.target_chat AND thread_id=NEW.target_topic ORDER BY id LIMIT 1)",
        key: "NEW.id||':'||NEW.phase",
        doc: "json_object('control',NEW.id,'phase',NEW.phase,'action',json_extract({doc},'$.action'),\
              'entry',json_object('chat_id',NEW.entry_chat,'thread_id',NEW.entry_topic))",
        ..event(
            "integrator_stream_interaction_goal_controls_update",
            "interaction_goal_controls",
            "UPDATE OF phase",
        )
    },
    // Gateway goals: set, each round, pause, completion and clearing.
    Event {
        session: "(SELECT id FROM sessions WHERE chat_id=NEW.chat_id AND thread_id=NEW.thread_id ORDER BY id LIMIT 1)",
        key: "NEW.id||':'||NEW.status||':'||NEW.rounds",
        text: "NEW.objective",
        doc: "json_object('goal',NEW.id,'status',NEW.status,'rounds',NEW.rounds,'parent_instruction',NEW.parent_instruction,\
              'last_instruction',NEW.last_instruction)",
        history: Some("NEW.updated_at"),
        ..event(
            "integrator_stream_gateway_goals_insert",
            "gateway_goals",
            "INSERT",
        )
    },
    Event {
        when: "NEW.status IS NOT OLD.status OR NEW.rounds IS NOT OLD.rounds OR NEW.id IS NOT OLD.id",
        session: "(SELECT id FROM sessions WHERE chat_id=NEW.chat_id AND thread_id=NEW.thread_id ORDER BY id LIMIT 1)",
        key: "NEW.id||':'||NEW.status||':'||NEW.rounds",
        text: "NEW.objective",
        doc: "json_object('goal',NEW.id,'status',NEW.status,'rounds',NEW.rounds,'parent_instruction',NEW.parent_instruction,\
              'last_instruction',NEW.last_instruction)",
        ..event(
            "integrator_stream_gateway_goals_update",
            "gateway_goals",
            "UPDATE",
        )
    },
    Event {
        row: "OLD",
        human: "OLD.human_id",
        session: "(SELECT id FROM sessions WHERE chat_id=OLD.chat_id AND thread_id=OLD.thread_id ORDER BY id LIMIT 1)",
        key: "OLD.id||':cleared'",
        doc: "json_object('goal',OLD.id,'status','cleared','rounds',OLD.rounds)",
        ..event(
            "integrator_stream_gateway_goals_delete",
            "gateway_goals",
            "DELETE",
        )
    },
    // Native goal recovery retries and each attempt.
    Event {
        session: "NEW.session_id",
        key: "NEW.id||':'||NEW.phase||':'||NEW.attempts",
        doc: "json_object('retry',NEW.id,'phase',NEW.phase,'attempts',NEW.attempts,'failed_turn',NEW.failed_turn,\
              'native_thread',NEW.native_thread)",
        history: Some("NEW.created_at"),
        ..event(
            "integrator_stream_goal_retries_insert",
            "goal_retries",
            "INSERT",
        )
    },
    Event {
        when: "NEW.phase IS NOT OLD.phase OR NEW.attempts IS NOT OLD.attempts",
        session: "NEW.session_id",
        key: "NEW.id||':'||NEW.phase||':'||NEW.attempts",
        doc: "json_object('retry',NEW.id,'phase',NEW.phase,'attempts',NEW.attempts,'failed_turn',NEW.failed_turn,\
              'native_thread',NEW.native_thread)",
        ..event(
            "integrator_stream_goal_retries_update",
            "goal_retries",
            "UPDATE OF phase,attempts",
        )
    },
    // Duties delivered as attributed inputs to a Claude-served general
    // conversation (returns, Tribe messages) and their phases.
    Event {
        session: "NEW.session_id",
        kind: "'original'",
        key: "NEW.id",
        text: "NEW.body",
        doc: "json_object('channel',NEW.kind,'role',CASE WHEN NEW.kind='tribu' THEN 'peer' ELSE 'authored' END,\
              'delivery',NEW.id,'input_id',NEW.input_id,'source',NEW.source,'harness',NEW.harness,'attempt',NEW.attempt)",
        history: Some("NEW.created_at"),
        ..event(
            "integrator_stream_general_deliveries_insert",
            "general_deliveries",
            "INSERT",
        )
    },
    Event {
        when: "NEW.phase IS NOT OLD.phase",
        session: "NEW.session_id",
        key: "NEW.id||':'||NEW.phase",
        doc: "json_object('delivery',NEW.id,'phase',NEW.phase,'local_turn',NEW.local_turn)",
        ..event(
            "integrator_stream_general_deliveries_update",
            "general_deliveries",
            "UPDATE OF phase",
        )
    },
    // Native questions and approvals put to the paired human.
    Event {
        doc_col: "payload_json",
        human: "NEW.requester",
        session: "NEW.session_id",
        key: "NEW.id||':'||NEW.state",
        doc: "json_object('interaction',NEW.id,'kind',NEW.kind,'state',NEW.state,'local_turn',NEW.local_turn,\
              'native_thread',NEW.native_thread)",
        history: Some("NEW.updated_at"),
        ..event(
            "integrator_stream_human_interactions_insert",
            "human_interactions",
            "INSERT",
        )
    },
    Event {
        when: "NEW.state IS NOT OLD.state",
        doc_col: "payload_json",
        human: "NEW.requester",
        session: "NEW.session_id",
        key: "NEW.id||':'||NEW.state",
        doc: "json_object('interaction',NEW.id,'kind',NEW.kind,'state',NEW.state,'local_turn',NEW.local_turn,\
              'native_thread',NEW.native_thread)",
        ..event(
            "integrator_stream_human_interactions_update",
            "human_interactions",
            "UPDATE OF state",
        )
    },
    // Delivery of a result to the topic that asked (delivered, withheld, ...).
    Event {
        session: "(SELECT session_id FROM interaction_requests WHERE id=NEW.request_id)",
        key: "NEW.id||':'||NEW.phase",
        doc: "json_object('delivery',NEW.id,'phase',NEW.phase,'result',NEW.result_id,'request',NEW.request_id,\
              'local_turn',(SELECT local_turn FROM interaction_results WHERE id=NEW.result_id))",
        history: Some(
            "(SELECT COALESCE(t.completed_at,t.started_at) FROM interaction_results r JOIN turns t ON t.id=r.local_turn WHERE r.id=NEW.result_id)",
        ),
        ..event(
            "integrator_stream_interaction_deliveries_insert",
            "interaction_deliveries",
            "INSERT",
        )
    },
    Event {
        when: "NEW.phase IS NOT OLD.phase",
        session: "(SELECT session_id FROM interaction_requests WHERE id=NEW.request_id)",
        key: "NEW.id||':'||NEW.phase",
        doc: "json_object('delivery',NEW.id,'phase',NEW.phase,'result',NEW.result_id,'request',NEW.request_id,\
              'local_turn',(SELECT local_turn FROM interaction_results WHERE id=NEW.result_id))",
        ..event(
            "integrator_stream_interaction_deliveries_update",
            "interaction_deliveries",
            "UPDATE OF phase",
        )
    },
    // Matrix requests made from the integrating conversation.
    Event {
        session: "NEW.entry_session",
        key: "NEW.id||':'||NEW.phase",
        doc: "json_object('matrix_request',NEW.id,'phase',NEW.phase,'source_channel',NEW.source_channel,\
              'source_event',NEW.source_event)",
        history: Some("NEW.created_at"),
        ..event(
            "integrator_stream_interaction_matrix_requests_insert",
            "interaction_matrix_requests",
            "INSERT",
        )
    },
    Event {
        when: "NEW.phase IS NOT OLD.phase",
        session: "NEW.entry_session",
        key: "NEW.id||':'||NEW.phase",
        doc: "json_object('matrix_request',NEW.id,'phase',NEW.phase,'source_channel',NEW.source_channel,\
              'source_event',NEW.source_event)",
        ..event(
            "integrator_stream_interaction_matrix_requests_update",
            "interaction_matrix_requests",
            "UPDATE OF phase",
        )
    },
    // Routing clarifications asked of the paired human.
    Event {
        key: "NEW.id||':'||NEW.phase",
        doc: "json_object('clarification',NEW.id,'phase',NEW.phase)",
        history: Some("NULL"),
        ..event(
            "integrator_stream_interaction_clarifications_insert",
            "interaction_clarifications",
            "INSERT",
        )
    },
    Event {
        when: "NEW.phase IS NOT OLD.phase",
        key: "NEW.id||':'||NEW.phase",
        doc: "json_object('clarification',NEW.id,'phase',NEW.phase)",
        ..event(
            "integrator_stream_interaction_clarifications_update",
            "interaction_clarifications",
            "UPDATE OF phase",
        )
    },
    // A status notice about a human original that has no Telegram message to
    // answer (DaimonApp web, Holodeck, voice). Telegram shows it as a reply;
    // these surfaces read it here, in the conversation where the human wrote.
    // Other operational audit rows stay out of the stream, and notices from
    // before this event are not backfilled.
    Event {
        when: "NEW.action='canonical_routing_notice' AND json_extract({doc},'$.visible')=1",
        doc_col: "details_json",
        human: "(SELECT creator_user_id FROM sessions WHERE chat_id=json_extract({doc},'$.origin.chat_id') \
                AND thread_id=json_extract({doc},'$.origin.thread_id') ORDER BY id LIMIT 1)",
        session: "(SELECT id FROM sessions WHERE chat_id=json_extract({doc},'$.origin.chat_id') \
                  AND thread_id=json_extract({doc},'$.origin.thread_id') ORDER BY id LIMIT 1)",
        kind: "'reply'",
        key: "CAST(NEW.id AS TEXT)",
        text: "json_extract({doc},'$.text')",
        doc: "json_patch(json_object('kind','original_notice','notice',json('true'),\
              'origin',json(json_extract({doc},'$.origin'))),\
              json_object('files',json(json_extract({doc},'$.files')),'asked_by',json(json_extract({doc},'$.asked_by'))))",
        ..event(
            "integrator_stream_original_notices_insert",
            "audit_log",
            "INSERT",
        )
    },
];

const GUARD: &str = "e.human_id IS NOT NULL AND e.source_key IS NOT NULL AND NOT EXISTS(SELECT 1 FROM integrator_stream x \
    WHERE x.source=e.source AND x.source_key=e.source_key AND x.kind=e.kind)";

fn expand(event: &Event, sql: &str) -> String {
    let valid = |row: &str| {
        format!(
            "(CASE WHEN json_valid({row}.{col}) THEN {row}.{col} END)",
            col = event.doc_col
        )
    };
    sql.replace("{doc}", &valid(event.row))
        .replace("{olddoc}", &valid("OLD"))
        .replace("DERIVED", DERIVED_PUBLICATION_KINDS)
}

/// What the event says, with the files that came with it named as every other
/// event names them and the client as it was reported. One without files, or
/// whose client did not say, says nothing of them.
fn said(event: &Event) -> String {
    if event.original.is_empty() {
        return event.doc.to_owned();
    }
    format!(
        "json_patch({doc},json_object('client',json(json_extract({original},'$.client')),'files',json((SELECT CASE WHEN count(*)>0 THEN json_group_array(json_object(\
         'name',json_extract(f.value,'$.name'),'media_type',json_extract(f.value,'$.mime'),\
         'bytes',json_extract(f.value,'$.size'),'sha256',json_extract(f.value,'$.sha256'))) END \
         FROM json_each(COALESCE(json_extract({original},'$.files'),'[]')) AS f))))",
        doc = event.doc,
        original = event.original
    )
}

/// The start of the text, what the event says and the whole text (`text,doc,whole`),
/// as the core writes them of its own: a text that fills the bound is whole in
/// its own event, which says how long it is and whether what a page carries is
/// only the start. Every event is written with it, so none offers what it has not.
fn bounded() -> String {
    format!(
        "substr(e.text,1,{TEXT_BOUND}),\
         CASE WHEN length(e.text)>{TEXT_BOUND} THEN json_set(COALESCE(e.doc,'{{}}'),'$.cut',json('true'),'$.chars',length(e.text)) \
         WHEN length(e.text)={TEXT_BOUND} THEN json_set(COALESCE(e.doc,'{{}}'),'$.chars',length(e.text)) ELSE e.doc END,\
         CASE WHEN length(e.text)>={TEXT_BOUND} THEN e.text END"
    )
}

fn projection(event: &Event, at: &str) -> String {
    expand(
        event,
        &format!(
            "SELECT {human} AS human_id,{session} AS session_id,{kind} AS kind,'{source}' AS source,\
             {key} AS source_key,{at} AS at,{text} AS text,{doc} AS doc",
            human = event.human,
            session = event.session,
            kind = event.kind,
            source = event.table,
            key = event.key,
            text = event.text,
            doc = said(event),
        ),
    )
}

fn trigger_sql(event: &Event) -> String {
    let when = if event.when.is_empty() {
        String::new()
    } else {
        format!(" WHEN {}", expand(event, event.when))
    };
    let insert = if event.key == "NULL" {
        String::new()
    } else {
        format!(
            "INSERT INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc,whole)
             SELECT e.human_id,e.session_id,e.kind,e.source,e.source_key,e.at,{}
             FROM ({}) AS e WHERE {GUARD}{};",
            bounded(),
            projection(event, NOW),
            event.unless
        )
    };
    format!(
        "CREATE TRIGGER IF NOT EXISTS {} AFTER {} ON {}{when} BEGIN {} {insert} END;",
        event.trigger,
        event.on,
        event.table,
        expand(event, event.before)
    )
}

/// The backfill of existing rows of the given source tables, in historical
/// order. Rows already in the stream are left as they are.
fn backfill_select(tables: &[&str]) -> Option<String> {
    let parts: Vec<String> = EVENTS
        .iter()
        .filter(|event| tables.contains(&event.table))
        .filter_map(|event| {
            let history = event.history?;
            let at = format!("COALESCE(strftime('%Y-%m-%dT%H:%M:%fZ',{history}),{NOW})");
            Some(format!(
                "{} FROM {} AS NEW WHERE {}",
                projection(event, &at),
                event.table,
                expand(event, event.backfill_where)
            ))
        })
        .collect();
    (!parts.is_empty()).then(|| {
        format!(
            "SELECT e.human_id,e.session_id,e.kind,e.source,e.source_key,e.at,{}
             FROM ({}) AS e WHERE {GUARD}
             ORDER BY e.at,CASE e.kind WHEN 'original' THEN 0 WHEN 'status' THEN 1 ELSE 2 END,e.source,e.source_key",
            bounded(),
            parts.join(" UNION ALL ")
        )
    })
}

/// The backfill query over every registered source, for a read-only timing.
#[cfg(test)]
pub(crate) fn full_backfill_select() -> String {
    let tables: Vec<&str> = STREAM_SOURCES.iter().map(|source| source.table).collect();
    backfill_select(&tables).expect("registered sources have a backfill")
}

pub(super) fn init_on(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS integrator_stream(
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            human_id INTEGER NOT NULL,
            session_id INTEGER,
            kind TEXT NOT NULL CHECK(kind IN ('original','reply','status')),
            source TEXT NOT NULL,
            source_key TEXT NOT NULL,
            at TEXT NOT NULL,
            text TEXT,
            doc TEXT,
            UNIQUE(source,source_key,kind));
         CREATE INDEX IF NOT EXISTS integrator_stream_human ON integrator_stream(human_id,seq);
         CREATE INDEX IF NOT EXISTS integrator_stream_topic ON integrator_stream(human_id,session_id,seq);
         CREATE TABLE IF NOT EXISTS integrator_stream_backfills(source TEXT PRIMARY KEY,completed_at TEXT NOT NULL);",
    )?;
    // The core adds it too, whoever comes first.
    let whole: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('integrator_stream') WHERE name='whole')",
        [],
        |row| row.get(0),
    )?;
    if !whole {
        conn.execute_batch("ALTER TABLE integrator_stream ADD COLUMN whole TEXT")?;
    }
    for event in EVENTS {
        let wanted = trigger_sql(event);
        // One that another release made may say less: this one's takes its place.
        let made: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name=?1",
                [event.trigger],
                |row| row.get(0),
            )
            .optional()?;
        let same = |made: &String| {
            let made = made.trim_start_matches("CREATE TRIGGER ");
            wanted
                .trim_start_matches("CREATE TRIGGER IF NOT EXISTS ")
                .trim_end_matches(';')
                == made.trim_end_matches(';')
        };
        let wanted = if made.is_some_and(|made| !same(&made)) {
            format!(
                "SAVEPOINT stream_trigger; DROP TRIGGER {}; {wanted} RELEASE stream_trigger;",
                event.trigger
            )
        } else {
            wanted
        };
        conn.execute_batch(&wanted)
            .with_context(|| format!("Could not create stream trigger {}", event.trigger))?;
    }
    for source in STREAM_SOURCES {
        for trigger in source.triggers {
            let present: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name=?1 AND tbl_name=?2)",
                params![trigger, source.table],
                |row| row.get(0),
            )?;
            anyhow::ensure!(present, "Integrator stream trigger {trigger} is missing");
        }
    }
    let mut missing = Vec::new();
    for source in STREAM_SOURCES {
        let done: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM integrator_stream_backfills WHERE source=?1)",
            [source.table],
            |row| row.get(0),
        )?;
        if !done {
            missing.push(source.table);
        }
    }
    if let Some(select) = backfill_select(&missing) {
        conn.execute(
            &format!(
                "INSERT OR IGNORE INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc,whole) {select}"
            ),
            [],
        )
        .context("Could not backfill the integrator stream")?;
    }
    for table in missing {
        conn.execute(
            "INSERT INTO integrator_stream_backfills(source,completed_at) VALUES(?1,?2)",
            params![table, now_string()],
        )?;
    }
    complete(conn)
}

/// The words of the events that fill the bound and were written by a release that
/// did not keep them whole: they are taken from the row that each one is of, only
/// if it still begins with what the event says. One whose row says something else
/// now, or is gone, says that it is only the start (`doc.only_start`). What the
/// new core wrote is completed by its entry, when it starts.
///
/// Each event says by itself if it is still to be done, and no mark says that all
/// were: a release put back for a while writes more of them.
/// This is only for as long as an older release can still write here: it is
/// retired with the old engine.
fn complete(conn: &Connection) -> Result<()> {
    let mut short: BTreeMap<String, Vec<(i64, String, String)>> = BTreeMap::new();
    let mut rows = conn.prepare(
        "SELECT source,seq,source_key,text FROM integrator_stream
         WHERE whole IS NULL AND length(text)>=?1
           AND json_extract(CASE WHEN json_valid(doc) THEN doc END,'$.only_start') IS NULL",
    )?;
    for row in rows.query_map([TEXT_BOUND], |r| {
        Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
    })? {
        let (source, one) = row?;
        short.entry(source).or_default().push(one);
    }
    let mut keep = conn.prepare(
        "UPDATE integrator_stream SET whole=?2,doc=json_set(CASE WHEN json_valid(doc) THEN doc ELSE '{}' END,'$.chars',length(?2)) WHERE seq=?1",
    )?;
    let mut mark = conn.prepare(
        "UPDATE integrator_stream SET doc=json_set(CASE WHEN json_valid(doc) THEN doc ELSE '{}' END,'$.only_start',json('true')) WHERE seq=?1",
    )?;
    for (source, events) in short {
        let mut words: HashMap<String, String> = HashMap::new();
        let mut asked = HashSet::new();
        if !EVENTS.iter().any(|event| event.table == source) {
            continue;
        }
        for event in EVENTS.iter().filter(|event| event.table == source) {
            let select = expand(
                event,
                &format!(
                    "SELECT k,t FROM (SELECT {} AS k,{} AS t FROM {} AS NEW) WHERE k IS NOT NULL AND length(t)>={TEXT_BOUND}",
                    event.key, event.text, event.table
                ),
            );
            // What only a change says has no row of its own to be read from.
            if event.key == "NULL" || select.contains("OLD.") || !asked.insert(select.clone()) {
                continue;
            }
            let mut there = conn.prepare(&select)?;
            for row in there.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
                let (key, text): (String, String) = row?;
                words.insert(key, text);
            }
        }
        for (seq, key, start) in events {
            // A status is of the row that it names before its phase.
            let of = || words.get(key.rsplit_once(':')?.0);
            let whole = words.get(&key).or_else(of);
            match whole.filter(|whole| whole.starts_with(&start)) {
                Some(whole) => keep.execute(params![seq, whole])?,
                None => mark.execute([seq])?,
            };
        }
    }
    Ok(())
}

/// What an event says to whoever reads it: all its words. Of one that has only
/// their start, that start, which says so and offers no more.
fn told(text: Option<String>, mut doc: Value, whole: Option<String>) -> (Option<String>, Value) {
    if let Some(whole) = whole {
        if let Some(doc) = doc.as_object_mut() {
            doc.remove("cut");
            doc.insert("chars".into(), whole.chars().count().into());
        }
        return (Some(whole), doc);
    }
    if doc["only_start"] != true {
        return (text, doc);
    }
    let start = text.map(|text| text.chars().take(TEXT_BOUND - 2).chain(['…']).collect());
    (start, doc)
}

fn page_on(conn: &Connection, human: i64, after: i64, limit: i64) -> Result<Value> {
    anyhow::ensure!(after >= 0, "Invalid stream cursor");
    let limit = limit.clamp(1, PAGE_BOUND);
    let mut statement = conn.prepare(
        "SELECT seq,session_id,kind,source,source_key,at,text,doc,whole FROM integrator_stream
         WHERE human_id=?1 AND seq>?2 ORDER BY seq LIMIT ?3",
    )?;
    let mut items = statement
        .query_map(params![human, after, limit + 1], |row| {
            let doc: Option<String> = row.get(7)?;
            let doc = doc.and_then(|doc| serde_json::from_str(&doc).ok());
            let (text, doc) = told(row.get(6)?, doc.unwrap_or(Value::Null), row.get(8)?);
            Ok(json!({
                "seq": row.get::<_, i64>(0)?,
                "session_id": row.get::<_, Option<i64>>(1)?,
                "kind": row.get::<_, String>(2)?,
                "source": row.get::<_, String>(3)?,
                "key": row.get::<_, String>(4)?,
                "at": row.get::<_, String>(5)?,
                "text": text,
                "doc": doc,
            }))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let more = items.len() as i64 > limit;
    items.truncate(limit as usize);
    let cursor = items
        .last()
        .and_then(|item| item["seq"].as_i64())
        .unwrap_or(after);
    Ok(json!({"schema":"telecodex.integrator-stream/v1","items":items,"after":cursor,"more":more}))
}

impl Store {
    pub(super) fn init_integrator_stream(&self) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        init_on(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Where the paired human's integrator stream ends now.
    pub fn integrator_stream_newest(&self, human: i64) -> Result<i64> {
        Ok(self.conn.lock().expect("store mutex poisoned").query_row(
            "SELECT COALESCE(MAX(seq),0) FROM integrator_stream WHERE human_id=?1",
            [human],
            |r| r.get(0),
        )?)
    }

    /// One page of the paired human's integrator stream after a sequence.
    pub fn integrator_stream_page(&self, human: i64, after: i64, limit: i64) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        page_on(&conn, human, after, limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interaction::{RequestRelation, ReturnRoute, SourceInput};
    use crate::models::{SessionKey, TurnRequest};
    use crate::store::ConversationInputEvent as E;

    fn defaults() -> SessionDefaults {
        super::super::tests::defaults()
    }

    fn open(path: &std::path::Path) -> Store {
        Store::open(path, &[100, 101], &defaults()).unwrap()
    }

    fn topic(store: &Store, thread: i64, native: &str) -> crate::models::SessionRecord {
        let key = SessionKey::new(100, Some(thread));
        store.ensure_session(key, 100, &defaults()).unwrap();
        store.set_session_codex_thread(key, native).unwrap();
        store.get_session(key).unwrap().unwrap()
    }

    fn source(channel: &str, event: &str, target: i64, text: &str) -> SourceInput {
        SourceInput {
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
            channel: channel.into(),
            event_id: event.into(),
            update_id: None,
            human_id: 100,
            target_sessions: vec![target],
            origin: ReturnRoute {
                chat_id: 100,
                thread_id: 7,
                message_id: Some(1),
            },
            text: text.into(),
        }
    }

    fn turn(store: &Store, session: &crate::models::SessionRecord, native: &str) -> i64 {
        let local = store
            .record_turn_started(
                session.id,
                &TurnRequest {
                    session_key: session.key,
                    from_user_id: 100,
                    prompt: "Gateway-composed prompt".into(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap();
        store.record_turn_native_thread(local, native).unwrap();
        local
    }

    #[derive(Debug, Clone, PartialEq)]
    struct Row {
        seq: i64,
        human: i64,
        session: Option<i64>,
        kind: String,
        source: String,
        key: String,
        text: Option<String>,
        doc: Value,
    }

    fn rows(store: &Store) -> Vec<Row> {
        let conn = store.conn.lock().unwrap();
        let mut statement = conn
            .prepare("SELECT seq,human_id,session_id,kind,source,source_key,text,doc FROM integrator_stream ORDER BY seq")
            .unwrap();
        statement
            .query_map([], |r| {
                Ok(Row {
                    seq: r.get(0)?,
                    human: r.get(1)?,
                    session: r.get(2)?,
                    kind: r.get(3)?,
                    source: r.get(4)?,
                    key: r.get(5)?,
                    text: r.get(6)?,
                    doc: serde_json::from_str(&r.get::<_, String>(7)?).unwrap(),
                })
            })
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap()
    }

    fn find<'a>(rows: &'a [Row], kind: &str, source: &str, key: &str) -> &'a Row {
        rows.iter()
            .find(|row| row.kind == kind && row.source == source && row.key == key)
            .unwrap_or_else(|| panic!("no {kind} {source} {key} in {rows:#?}"))
    }

    #[test]
    fn both_events_of_an_app_original_name_its_files_and_its_client() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        let store = open(&path);
        let general = topic(&store, 7, "general");
        let target = topic(&store, 9, "target");
        let shot = dir.path().join("shot.jpg");
        std::fs::write(&shot, b"\xff\xd8\xff the garden").unwrap();
        let download = crate::models::LocalAttachment {
            path: shot,
            file_name: "shot.jpg".into(),
            mime_type: Some("image/jpeg".into()),
            kind: crate::models::AttachmentKind::Image,
            transcript: None,
        };
        let kept = crate::files::retain_downloads(&path, &[download]).unwrap();
        let (sha, bytes) = (kept[0].sha256.clone(), kept[0].size);
        let kept = json!(kept);
        for (id, files) in [
            ("with", Some(&kept)),
            ("empty", Some(&json!([]))),
            ("none", None),
        ] {
            let mut doc = json!({"id":id,"human":100,"entry":general.key,"session":general.id,
                "native":"general","epoch":"initial","text":"look","paired_actor":true,
                "question_versions":{},"reply":{"source":"session:9","revision":""},
                "phase":"retained","local_turn":null,"retired":false});
            if let Some(files) = files {
                doc["files"] = files.clone();
                doc["client"] = json!({"surface":"daimonapp","device":"phone"});
            }
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "INSERT INTO conversation_inputs(id,human_id,session_id,native_thread,phase,doc,instance_id,created_at)
                     VALUES(?1,100,?2,'general','retained',?3,'here','2026-12-31T06:31:26Z')",
                    params![id, general.id, doc.to_string()],
                )
                .unwrap();
            let mut said = source("conversation", id, target.id, "look");
            said.origin.message_id = None;
            store
                .interaction_admit(&said, target.key, RequestRelation::New)
                .unwrap();
        }
        // another channel may call its own events the same
        store
            .interaction_admit(
                &source("local-session", "with", target.id, "look"),
                target.key,
                RequestRelation::New,
            )
            .unwrap();
        let rows = rows(&store);
        let of = |source: &str, name: &str, id: &str| -> Vec<&Value> {
            let mine = rows
                .iter()
                .filter(|r| r.kind == "original" && r.source == source);
            mine.map(|r| &r.doc).filter(|d| d[name] == id).collect()
        };
        let named =
            json!([{"name":"shot.jpg","media_type":"image/jpeg","bytes":bytes,"sha256":sha}]);
        for (source, name) in [
            ("conversation_inputs", "input_id"),
            ("interaction_sources", "conversation_input"),
        ] {
            let [with] = of(source, name, "with")[..] else {
                panic!("{source} {rows:#?}")
            };
            assert_eq!(with["files"], named, "{source}");
            assert_eq!(
                with["client"],
                json!({"surface":"daimonapp","device":"phone"}),
                "{source}"
            );
            assert_eq!(with["voice"], json!(false), "the rest is as it was");
            for id in ["empty", "none"] {
                let [without] = of(source, name, id)[..] else {
                    panic!("{source} {id} {rows:#?}")
                };
                assert!(without.get("files").is_none(), "{source} {id}");
                assert_eq!(
                    without.get("client").is_some(),
                    id == "empty",
                    "{source} {id}"
                );
            }
        }
        let [other] = of("interaction_sources", "channel", "local-session")[..] else {
            panic!("{rows:#?}")
        };
        assert!(other.get("files").is_none() && other.get("client").is_none());
    }

    /// An original that a page cuts is whole in its own events: what was
    /// written, what a recording says once it is written down, and its copy in
    /// the topic. The event says how long it is and whether it is cut.
    #[test]
    fn an_original_is_whole_in_the_events_that_show_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        let long = |n: usize| "ñ".repeat(n - 1) + ".";
        let sizes = [TEXT_BOUND - 1, TEXT_BOUND, TEXT_BOUND + 274];
        let kept = |store: &Store| -> Vec<(String, String, Value, Option<String>)> {
            let conn = store.conn.lock().unwrap();
            let mut all = conn
                .prepare(
                    "SELECT source||':'||kind,text,doc,whole FROM integrator_stream
                     WHERE text IS NOT NULL AND text<>'' ORDER BY seq",
                )
                .unwrap();
            let rows = all.query_map([], |r| {
                let doc: String = r.get(2)?;
                let doc = serde_json::from_str(&doc).unwrap();
                Ok((r.get(0)?, r.get(1)?, doc, r.get(3)?))
            });
            rows.unwrap().map(|r| r.unwrap()).collect()
        };
        let check = |rows: &[(String, String, Value, Option<String>)], of: &str| {
            let of: Vec<_> = rows.iter().filter(|r| r.0 == of).collect();
            assert_eq!(of.len(), sizes.len(), "{rows:#?}");
            for ((_, text, doc, whole), size) in of.into_iter().zip(sizes) {
                let all = long(size);
                assert_eq!(*text, all.chars().take(TEXT_BOUND).collect::<String>());
                assert_eq!(doc.get("cut"), (size > TEXT_BOUND).then_some(&json!(true)));
                let fills = size >= TEXT_BOUND;
                assert_eq!(doc.get("chars"), fills.then(|| json!(size)).as_ref());
                assert_eq!(*whole, fills.then_some(all));
            }
        };
        let store = open(&path);
        let general = topic(&store, 7, "general");
        let target = topic(&store, 9, "target");
        for (n, size) in sizes.into_iter().enumerate() {
            let doc = |text: &str| {
                json!({"id":format!("in-{n}"),"human":100,"entry":general.key,"session":general.id,
                    "native":"general","epoch":"initial","text":text,"paired_actor":true,
                    "question_versions":{},"phase":"retained","local_turn":null,"retired":false})
            };
            let said = doc(&long(size)).to_string();
            let conn = store.conn.lock().unwrap();
            for (id, first) in [
                (format!("in-{n}"), said.clone()),
                (format!("voice-{n}"), doc("").to_string()),
            ] {
                conn.execute(
                    "INSERT INTO conversation_inputs(id,human_id,session_id,native_thread,phase,doc,instance_id,created_at)
                     VALUES(?1,100,?2,'general','preparing',?3,'here','2026-12-31T06:31:26Z')",
                    params![id, general.id, first],
                )
                .unwrap();
            }
            conn.execute(
                "UPDATE conversation_inputs SET phase='retained',doc=?2 WHERE id=?1",
                params![format!("voice-{n}"), said],
            )
            .unwrap();
            drop(conn);
            let mut there = source("conversation", &format!("in-{n}"), target.id, &long(size));
            there.origin.message_id = None;
            store
                .interaction_admit(&there, target.key, RequestRelation::New)
                .unwrap();
        }
        let rows = kept(&store);
        for of in [
            "conversation_inputs:original",
            "conversation_inputs:status",
            "interaction_sources:original",
        ] {
            check(&rows, of);
        }
        // The same from a history written before there was a stream.
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch("DROP TABLE integrator_stream; DROP TABLE integrator_stream_backfills;")
            .unwrap();
        init_on(&store.conn.lock().unwrap()).unwrap();
        check(&kept(&store), "interaction_sources:original");
    }

    /// What an earlier release wrote gives all its words too, from the row that
    /// each event is of, also a status whose original went on to another phase.
    #[test]
    fn an_event_of_an_earlier_release_gives_all_its_words() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        let long = |of: &str| format!("{of} {}.", "ñ".repeat(TEXT_BOUND + 270));
        let store = open(&path);
        let general = topic(&store, 7, "general");
        {
            let conn = store.conn.lock().unwrap();
            let doc = |id: &str, text: &str| json!({"id": id, "text": text}).to_string();
            for id in ["said", "changed"] {
                conn.execute(
                    "INSERT INTO conversation_inputs(id,human_id,session_id,native_thread,phase,doc,instance_id,created_at)
                     VALUES(?1,100,?2,'general','preparing',?3,'here','2026-12-31T06:31:26Z')",
                    params![id, general.id, doc(id, "")],
                )
                .unwrap();
                for phase in ["retained", "accepted"] {
                    conn.execute(
                        "UPDATE conversation_inputs SET phase=?2,doc=?3 WHERE id=?1",
                        params![id, phase, doc(id, &long(id))],
                    )
                    .unwrap();
                }
            }
            // as that release left it
            conn.execute_batch(
                "UPDATE integrator_stream SET whole=NULL,doc=json_remove(doc,'$.cut','$.chars');
                 UPDATE conversation_inputs SET doc=json_set(doc,'$.text','other words') WHERE id='changed';
                 DELETE FROM integrator_stream WHERE text='other words';",
            )
            .unwrap();
            let short =
                "SELECT count(*) FROM integrator_stream WHERE length(text)=4000 AND whole IS NULL";
            let short: i64 = conn.query_row(short, [], |r| r.get(0)).unwrap();
            assert_eq!(short, 2);
        }
        drop(store);
        let store = open(&path);
        let told = || {
            let page = store.integrator_stream_page(100, 0, 100).unwrap();
            let items = page["items"].as_array().unwrap().clone();
            let of = |e: &Value| e["text"].as_str().is_some_and(|text| text.len() > 20);
            let all: Vec<Value> = items.into_iter().filter(of).collect();
            all
        };
        let [said, changed] = &told()[..] else {
            panic!("{:#?}", told())
        };
        assert_eq!(said["text"], long("said"));
        assert_eq!(said["doc"]["chars"], long("said").chars().count());
        assert_eq!(said["doc"].get("cut"), None);
        // the start of the other is all there is: it says so, and offers no more
        let start: String = long("changed").chars().take(TEXT_BOUND - 2).collect();
        assert_eq!(changed["text"], format!("{start}…"));
        assert_eq!(changed["doc"]["only_start"], true);
        assert_eq!(changed["doc"].get("chars"), None);
        // That release is put back, and writes one more: once this one returns, it
        // is whole too, and what was already settled stays as it was.
        let before = told();
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO conversation_inputs(id,human_id,session_id,native_thread,phase,doc,instance_id,created_at)
                 VALUES('between',100,?1,'general','accepted',?2,'here','2026-12-31T07:31:26Z')",
                params![general.id, json!({"id": "between", "text": long("between")}).to_string()],
            )
            .unwrap();
            let made = conn
                .execute(
                    "UPDATE integrator_stream SET whole=NULL,doc=json_remove(doc,'$.cut','$.chars')
                     WHERE source_key LIKE 'between%' AND length(text)=4000",
                    [],
                )
                .unwrap();
            assert!(made > 0);
        }
        drop(store);
        let store = open(&path);
        let page = store.integrator_stream_page(100, 0, 100).unwrap();
        let after: Vec<&Value> = (page["items"].as_array().unwrap().iter())
            .filter(|e| e["text"].as_str().is_some_and(|text| text.len() > 20))
            .collect();
        assert_eq!(after[..2], [&before[0], &before[1]]);
        assert!(after.len() > 2);
        for one in &after[2..] {
            assert_eq!(one["text"], long("between"));
            assert_eq!(one["doc"].get("cut"), None);
        }
    }

    #[test]
    fn every_registered_stream_trigger_exists_on_its_table() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = open(file.path());
        let conn = store.conn.lock().unwrap();
        for source in STREAM_SOURCES {
            assert!(
                !source.triggers.is_empty(),
                "{} has no trigger",
                source.table
            );
            for trigger in source.triggers {
                let table: Option<String> = conn
                    .query_row(
                        "SELECT tbl_name FROM sqlite_schema WHERE type='trigger' AND name=?1",
                        [trigger],
                        |r| r.get(0),
                    )
                    .optional()
                    .unwrap();
                assert_eq!(
                    table.as_deref(),
                    Some(source.table),
                    "missing trigger {trigger}"
                );
            }
        }
        // The registry and the trigger definitions name the same triggers.
        let registered: std::collections::BTreeSet<_> = STREAM_SOURCES
            .iter()
            .flat_map(|source| source.triggers.iter().map(move |t| (source.table, *t)))
            .collect();
        let defined: std::collections::BTreeSet<_> =
            EVENTS.iter().map(|e| (e.table, e.trigger)).collect();
        assert_eq!(registered, defined);
        // Nothing else writes the stream: only these triggers name it.
        let writers: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_schema WHERE type='trigger' AND sql LIKE '%integrator_stream%' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        let expected: std::collections::BTreeSet<String> =
            defined.iter().map(|(_, t)| t.to_string()).collect();
        assert_eq!(
            writers
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>(),
            expected
        );
    }

    /// A table that can hold a human's original, reply or status must be a
    /// stream source or a justified exclusion. A new per-topic store that
    /// bypasses the integrating stream fails here.
    #[test]
    fn original_notices_without_a_telegram_message_enter_the_stream() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = open(file.path());
        let entry = topic(&store, 7, "native-entry");
        let origin = json!({"chat_id":100,"thread_id":7,"message_id":null});
        store
            .audit(None, "canonical_routing_notice",
                json!({"origin":origin,"native":"native-entry","text":"#Game: saved and retried.","visible":true}))
            .unwrap();
        store
            .audit(None, "canonical_routing_notice",
                json!({"origin":origin,"native":"native-entry","text":"Observer card","visible":false}))
            .unwrap();
        store
            .audit(
                None,
                "canonical_routing_notice",
                json!({"origin":origin,"native":"native-entry","text":"Older notice"}),
            )
            .unwrap();
        store
            .audit(
                None,
                "other_action",
                json!({"origin":origin,"text":"x","visible":true}),
            )
            .unwrap();
        let rows = rows(&store);
        let notices: Vec<_> = rows
            .iter()
            .filter(|row| row.source == "audit_log")
            .collect();
        assert_eq!(notices.len(), 1, "{rows:#?}");
        let notice = notices[0];
        assert_eq!(notice.kind, "reply");
        assert_eq!(notice.human, 100);
        assert_eq!(notice.session, Some(entry.id));
        assert_eq!(notice.text.as_deref(), Some("#Game: saved and retried."));
        assert_eq!(notice.doc["kind"], "original_notice");
        assert_eq!(notice.doc["notice"], true);
    }

    #[test]
    fn full_backfill_query_prepares_on_a_fresh_store() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = open(file.path());
        let sql = full_backfill_select();
        println!("{sql}");
        store.conn.lock().unwrap().prepare(&sql).unwrap();
    }

    #[test]
    fn every_conversation_table_is_a_stream_source_or_a_justified_exclusion() {
        const IDENTITY: &[&str] = &["human_id", "from_user_id", "human", "requester"];
        const CONTENT: &[&str] = &[
            "text",
            "body",
            "assistant_text",
            "reply",
            "message",
            "prompt",
            "question",
            "objective",
            "original",
            "originals",
            "result",
            "phase",
            "status",
            "state",
        ];
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = open(file.path());
        let conn = store.conn.lock().unwrap();
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        let sources: Vec<&str> = STREAM_SOURCES.iter().map(|s| s.table).collect();
        let excluded: Vec<&str> = STREAM_EXCLUSIONS.iter().map(|(t, _)| *t).collect();
        let mut bypassing = Vec::new();
        for table in &tables {
            let columns: Vec<String> = conn
                .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<std::result::Result<_, _>>()
                .unwrap();
            let human = columns.iter().any(|c| IDENTITY.contains(&c.as_str()));
            let content = columns.iter().any(|c| CONTENT.contains(&c.as_str()));
            if human
                && content
                && !sources.contains(&table.as_str())
                && !excluded.contains(&table.as_str())
            {
                bypassing.push(table.clone());
            }
        }
        assert!(
            bypassing.is_empty(),
            "tables holding a human's content outside the integrator stream: {bypassing:?}; \
             register them in STREAM_SOURCES with triggers or justify them in STREAM_EXCLUSIONS"
        );
        for table in sources.iter().chain(&excluded) {
            assert!(
                tables.iter().any(|t| t == table),
                "registry names a missing table {table}"
            );
        }
        for (table, reason) in STREAM_EXCLUSIONS {
            assert!(reason.len() > 12, "{table} needs a reason");
            assert!(
                !sources.contains(table),
                "{table} is both a source and excluded"
            );
        }
    }

    #[test]
    fn every_ingress_and_reply_path_records_in_capture_order() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = open(file.path());
        let entry_key = SessionKey::new(100, Some(1));
        store.ensure_session(entry_key, 100, &defaults()).unwrap();
        store
            .set_session_codex_thread(entry_key, "entry-native")
            .unwrap();
        let entry = store.get_session(entry_key).unwrap().unwrap();
        let binding = store
            .interaction_presentation_list(100, entry_key, 0, 0)
            .unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_string();
        let work = topic(&store, 7, "native-7");
        let claude = topic(&store, 8, "claude-8");

        // 1. A Telegram topic original, routed to its topic.
        let mut telegram = source("telegram:9", "501", work.id, "Telegram original");
        telegram.update_id = Some(501);
        let (instruction, _) = store
            .interaction_admit(&telegram, work.key, RequestRelation::New)
            .unwrap();
        // 2. A web Conversation original in the integrating conversation.
        let web = Uuid::now_v7().to_string();
        store
            .conversation_input_capture(100, entry_key, &binding, &web, "Web original")
            .unwrap();
        // 3. A web voice original: capture, then its committed transcript.
        let clip = Uuid::now_v7().to_string();
        store
            .conversation_voice_capture(
                100,
                entry_key,
                &binding,
                &clip,
                crate::store::ConversationVoice {
                    transcription_profile: None,
                    avatar_interrupt: None,
                    late: None,
                    preserve_original: None,
                    audio_sha256: "a".repeat(64),
                    mime: "audio/wav".into(),
                    capture_stop: None,
                    transcription: None,
                },
                true,
            )
            .unwrap();
        store.conversation_voice_validate(100, &clip).unwrap();
        store
            .conversation_voice_commit(
                100,
                &clip,
                "Spoken original",
                crate::voice::TranscriptSource {
                    audio_sha256: "a".repeat(64),
                    telegram_file_id: None,
                    capture_id: Some(clip.clone()),
                    capture_stop: None,
                    configured_transcriber: "synthetic/asr".into(),
                    actual_transcriber: None,
                    committed_at: now_string(),
                    audio_millis: 100,
                    preparation_millis: 1,
                    transcription_millis: 1,
                    interpretation: "machine".into(),
                },
            )
            .unwrap();
        // A phase change of the web original is a status event.
        store.conversation_input_event(100, &web, E::Queue).unwrap();
        // 4. A native final result in the topic and its recorded result.
        let local = turn(&store, &work, "native-7");
        store
            .record_native_message(
                local,
                "native-7",
                "nt-1",
                "item-c",
                Some("commentary"),
                "Working",
            )
            .unwrap();
        store
            .record_native_message(
                local,
                "native-7",
                "nt-1",
                "item-f",
                Some("final_answer"),
                "Topic reply",
            )
            .unwrap();
        store
            .record_turn_finished(local, "completed", Some("Topic reply"))
            .unwrap();
        // 5. A console reply in a Claude topic.
        let console_turn = turn(&store, &claude, "claude-8");
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET execution_harness='claude',execution_generation=
                  (SELECT generation FROM conversation_entry_generations WHERE session_id=turns.session_id) WHERE id=?1",
                [console_turn],
            )
            .unwrap();
        assert!(
            store
                .topic_console_output(claude.key, 100, "agent-1", "Console reply")
                .unwrap()
                .retained()
        );
        // 6. A session result returned to its caller.
        let result = source(
            "local-session-result",
            "result-1",
            work.id,
            "Session result",
        );
        store
            .interaction_admit(&result, work.key, RequestRelation::New)
            .unwrap();
        // 7. A goal and its continuation round.
        store
            .gateway_goal_set(work.key, 100, "Ship it", &instruction.id)
            .unwrap();
        let round = source(
            crate::store::gateway_goals::GOAL_CHANNEL,
            "goal-round-1",
            work.id,
            "[Gateway goal, round 1] Continue",
        );
        store
            .interaction_admit(&round, work.key, RequestRelation::New)
            .unwrap();
        store
            .gateway_goal_status(work.key, 100, "paused", None)
            .unwrap();
        // 8. A completed turn without native items keeps its assistant text.
        let plain = turn(&store, &work, "native-7");
        store
            .record_turn_finished(plain, "completed", Some("Plain reply"))
            .unwrap();

        let all = rows(&store);
        assert!(all.iter().all(|row| row.human == 100));
        let telegram_row = find(
            &all,
            "original",
            "interaction_sources",
            &instruction.input_id,
        );
        assert_eq!(telegram_row.session, Some(work.id));
        assert_eq!(telegram_row.text.as_deref(), Some("Telegram original"));
        assert_eq!(telegram_row.doc["role"], "human");
        assert_eq!(telegram_row.doc["channel"], "telegram:9");
        let routed = find(
            &all,
            "status",
            "interaction_instructions",
            &format!("{}:queued", instruction.id),
        );
        assert_eq!(routed.session, Some(work.id));
        assert_eq!(routed.doc["input_id"], instruction.input_id.as_str());
        let web_row = find(&all, "original", "conversation_inputs", &web);
        assert_eq!(web_row.session, Some(entry.id));
        assert_eq!(web_row.text.as_deref(), Some("Web original"));
        assert_eq!(web_row.doc["role"], "human");
        let queued = find(
            &all,
            "status",
            "conversation_inputs",
            &format!("{web}:queued"),
        );
        assert_eq!(queued.doc["previous"], "retained");
        assert!(queued.text.is_none());
        let voice = find(&all, "original", "conversation_inputs", &clip);
        assert_eq!(voice.doc["voice"], true);
        let transcript = find(
            &all,
            "status",
            "conversation_inputs",
            &format!("{clip}:retained"),
        );
        assert_eq!(transcript.text.as_deref(), Some("Spoken original"));
        assert!(voice.seq < transcript.seq);
        let reply = find(
            &all,
            "reply",
            "interaction_native_messages",
            "native-7:nt-1:item-f",
        );
        assert_eq!(reply.session, Some(work.id));
        assert_eq!(reply.text.as_deref(), Some("Topic reply"));
        assert_eq!(reply.doc["local_turn"], local);
        assert!(
            !all.iter().any(|row| row.key == "native-7:nt-1:item-c"),
            "progress stays per topic"
        );
        assert!(!all.iter().any(|row| row.kind == "reply"
            && row.source == "turns"
            && row.key == local.to_string()));
        find(&all, "status", "turns", &format!("{local}:running"));
        let done = find(&all, "status", "turns", &format!("{local}:completed"));
        assert!(reply.seq < done.seq);
        let console = all
            .iter()
            .find(|row| {
                row.source == "topic_publications" && row.doc["source"] == "console:agent-1"
            })
            .unwrap();
        assert_eq!(
            (console.kind.as_str(), console.session),
            ("reply", Some(claude.id))
        );
        assert_eq!(console.doc["console"], true);
        assert_eq!(console.text.as_deref(), Some("Console reply"));
        let session_result = all
            .iter()
            .find(|row| row.kind == "original" && row.doc["channel"] == "local-session-result")
            .unwrap();
        assert_eq!(session_result.doc["role"], "authored");
        assert_eq!(session_result.session, Some(work.id));
        let goal = all
            .iter()
            .filter(|row| row.source == "gateway_goals")
            .map(|row| row.doc["status"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(goal, ["active", "paused"]);
        let continuation = all
            .iter()
            .find(|row| {
                row.kind == "original"
                    && row.doc["channel"] == crate::store::gateway_goals::GOAL_CHANNEL
            })
            .unwrap();
        assert_eq!(continuation.doc["role"], "authored");
        let plain_reply = find(&all, "reply", "turns", &plain.to_string());
        assert_eq!(plain_reply.text.as_deref(), Some("Plain reply"));
        // Capture order: each path's first event follows the previous path's.
        let order = [
            telegram_row.seq,
            web_row.seq,
            voice.seq,
            queued.seq,
            reply.seq,
            console.seq,
            session_result.seq,
            continuation.seq,
            plain_reply.seq,
        ];
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
        // The owner's page reads the same events in order, and nobody else's.
        let page = store.integrator_stream_page(100, 0, 3).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 3);
        assert_eq!(page["more"], true);
        let next = store
            .integrator_stream_page(100, page["after"].as_i64().unwrap(), PAGE_BOUND)
            .unwrap();
        assert_eq!(3 + next["items"].as_array().unwrap().len(), all.len());
        assert!(
            store.integrator_stream_page(101, 0, 10).unwrap()["items"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn telegram_voice_original_and_results_join_their_reply() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = open(file.path());
        let work = topic(&store, 7, "native-7");
        // A Telegram voice clip: preparation, then its committed transcript.
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at) VALUES(601,'{}','processing','x',?1)",
                [now_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO interaction_voice_inputs(update_id,human_id,session_id,native,phase,instance_id) VALUES(601,100,?1,'native-7','preparing','x')",
                [work.id],
            )
            .unwrap();
            conn.execute(
                "UPDATE interaction_voice_inputs SET phase='committed',text='Transcribed voice' WHERE update_id=601",
                [],
            )
            .unwrap();
        }
        let local = turn(&store, &work, "native-7");
        store
            .record_native_message(
                local,
                "native-7",
                "nt",
                "final",
                Some("final_answer"),
                "Answer",
            )
            .unwrap();
        // A result recorded after its native final joins that reply.
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO interaction_results(id,local_turn,native_thread,native_turn,item_id,body,claim)
                 VALUES('result-1',?1,'native-7','nt','final','Answer','{\"requests\":[\"r\"]}')",
                [local],
            )
            .unwrap();
        // A live correction without a native final item is its own reply.
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO interaction_results(id,local_turn,native_thread,native_turn,item_id,body)
                 VALUES('result-2',?1,'native-7','nt','claude-correction:x:1','Corrected')",
                [local],
            )
            .unwrap();
        let all = rows(&store);
        let preparing = find(&all, "status", "interaction_voice_inputs", "601:preparing");
        assert_eq!(
            (preparing.session, preparing.text.as_deref()),
            (Some(work.id), None)
        );
        let committed = find(&all, "status", "interaction_voice_inputs", "601:committed");
        assert_eq!(committed.text.as_deref(), Some("Transcribed voice"));
        assert_eq!(committed.doc["voice"], true);
        let reply = find(
            &all,
            "reply",
            "interaction_native_messages",
            "native-7:nt:final",
        );
        assert_eq!(reply.doc["result"], "result-1");
        assert_eq!(reply.doc["claim"]["requests"][0], "r");
        assert!(
            !all.iter()
                .any(|row| row.source == "interaction_results" && row.key == "native-7:nt:final")
        );
        let correction = find(
            &all,
            "reply",
            "interaction_results",
            "native-7:nt:claude-correction:x:1",
        );
        assert_eq!(correction.doc["correction"], true);
        assert_eq!(correction.text.as_deref(), Some("Corrected"));
    }

    #[test]
    fn backfill_of_a_store_from_before_the_stream_yields_its_originals_replies_and_statuses() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let live;
        {
            let store = open(file.path());
            let work = topic(&store, 7, "native-7");
            let mut telegram = source("telegram:9", "701", work.id, "Before the stream");
            telegram.update_id = Some(701);
            store
                .interaction_admit(&telegram, work.key, RequestRelation::New)
                .unwrap();
            let local = turn(&store, &work, "native-7");
            store
                .record_native_message(
                    local,
                    "native-7",
                    "nt",
                    "f",
                    Some("final_answer"),
                    "Old reply",
                )
                .unwrap();
            store
                .record_turn_finished(local, "completed", Some("Old reply"))
                .unwrap();
            let plain = turn(&store, &work, "native-7");
            store.record_turn_finished(plain, "failed", None).unwrap();
            let result = source("local-session-result", "r-1", work.id, "Old session result");
            store
                .interaction_admit(&result, work.key, RequestRelation::New)
                .unwrap();
            store
                .topic_publication_notice(local, "Collector notice")
                .unwrap();
            store
                .gateway_goal_set(work.key, 100, "Old goal", "parent")
                .unwrap();
            live = rows(&store);
            // Remove the stream as if this store predated it.
            let conn = store.conn.lock().unwrap();
            for event in EVENTS {
                conn.execute_batch(&format!("DROP TRIGGER {};", event.trigger))
                    .unwrap();
            }
            conn.execute_batch(
                "DROP TABLE integrator_stream; DROP TABLE integrator_stream_backfills;",
            )
            .unwrap();
        }
        let store = open(file.path());
        let backfilled = rows(&store);
        let strip = |rows: &[Row]| -> Vec<Row> {
            rows.iter()
                .map(|row| Row {
                    seq: 0,
                    ..row.clone()
                })
                .collect()
        };
        let (live, backfilled) = (strip(&live), strip(&backfilled));
        // Every original and reply is backfilled exactly as it was recorded live.
        for row in live.iter().filter(|row| row.kind != "status") {
            assert!(backfilled.contains(row), "not backfilled: {row:#?}");
        }
        assert_eq!(
            live.iter().filter(|row| row.kind != "status").count(),
            backfilled.iter().filter(|row| row.kind != "status").count()
        );
        // Each status source keeps its current status (a restart may advance
        // it); earlier transitions were never retained by the source tables.
        let entity = |row: &Row| {
            (
                row.source.clone(),
                row.key.split(':').next().unwrap().to_owned(),
            )
        };
        for row in backfilled.iter().filter(|row| row.kind == "status") {
            assert!(
                live.iter().any(|seen| entity(seen) == entity(row)),
                "backfill invented {row:#?}"
            );
        }
        for row in live.iter().filter(|row| row.kind == "status") {
            assert!(
                backfilled.iter().any(|kept| entity(kept) == entity(row)),
                "status source lost {row:#?}"
            );
        }
        assert!(
            backfilled
                .iter()
                .any(|row| row.source == "turns" && row.key.ends_with(":failed"))
        );
        // Historical order: the original precedes its reply.
        let all = rows(&store);
        let original = all
            .iter()
            .position(|row| row.text.as_deref() == Some("Before the stream"))
            .unwrap();
        let reply = all
            .iter()
            .position(|row| row.text.as_deref() == Some("Old reply"))
            .unwrap();
        assert!(original < reply);
        // The backfill runs once; a restart neither repeats nor loses events.
        drop(store);
        let store = open(file.path());
        assert_eq!(rows(&store), all);
    }
}
