//! Continuity export, verify and restore of one conversation (core-spec §2, M1).
//!
//! 'export' reads a conversation's C1-C12 state from a Gateway store through one
//! read-only transaction and writes it as a self-checking, compressed bundle.
//! 'verify' checks a bundle against a store: nothing lost, changed or
//! duplicated, the same native session, addresses and workspace, every carried
//! file present with its digest. 'restore' writes a bundle into an empty
//! scratch store created by this engine, for the isolated restore check.
//! None of these writes the source store or calls the owner socket. 'goals'
//! reads a conversation's goals; 'goal-clear' clears them, only while
//! that conversation moves, and 'goal-restore' puts them back when it did not:
//! those two write it (`continuity/goals.rs`).
use anyhow::{Context, Result, bail, ensure};
use base64::Engine as _;
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

mod goals;
mod next;

pub(crate) const FORMAT: &str = "daimon-continuity/1";
const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

#[derive(Clone, Copy)]
enum Class {
    /// Carried in the bundle; a loss stops this conversation's move.
    Contract(&'static str),
    /// A rebuildable cache or projection: counted, not carried (§2).
    Rebuildable,
    /// Not owned by one conversation.
    Global,
}
use Class::{Contract as C, Global as G, Rebuildable as R};

/// Every table of the store is classified here. An unclassified table stops
/// the export, so a new table cannot be left out silently.
// table, class, contract item, filter
const RULES: &[(&str, Class, &str)] = &[
    (
        "sessions",
        C("C2 C3 C12 conversation, native session, workspace"),
        "id=:s",
    ),
    ("users", C("C2 paired human"), "tg_user_id=:h"),
    ("turns", C("C2 history"), "session_id=:s"),
    (
        "session_archive",
        C("C2 conversation archive state"),
        "session_id=:s",
    ),
    (
        "session_archive_receipts",
        C("C2 conversation archive receipts"),
        "session_id=:s",
    ),
    (
        "incoming_updates",
        C("C4 Telegram originals"),
        "update_id IN @UPDATES",
    ),
    ("conversation_inputs", C("C4 originals"), "session_id=:s"),
    (
        "interaction_session_authors",
        C("C4 authorship"),
        "input_id IN @INPUTS OR input_id IN (SELECT input_id FROM interaction_instructions WHERE session_id=:s)",
    ),
    (
        "general_telegram_originals",
        C("C4 originals"),
        "input_id IN @INPUTS OR update_id IN @UPDATES",
    ),
    (
        "original_ingress_order",
        C("C4 ingress order"),
        "event_id IN @INPUTS OR event_id IN (SELECT CAST(update_id AS TEXT) FROM incoming_updates WHERE update_id IN @UPDATES)",
    ),
    (
        "interaction_sources",
        C("C4 originals"),
        "(origin_chat=:c AND origin_thread=:t) OR update_id IN @UPDATES",
    ),
    (
        "interaction_instructions",
        C("C4 C5 instructions"),
        "session_id=:s",
    ),
    (
        "interaction_requests",
        C("C4 answer obligations"),
        "session_id=:s",
    ),
    (
        "interaction_request_links",
        C("C4 answer obligations"),
        "request_id IN @REQS OR instruction_id IN @INSTR",
    ),
    (
        "interaction_direct_parents",
        C("C4 answer obligations"),
        "instruction IN @INSTR",
    ),
    (
        "native_input_receipts",
        C("C4 receipts"),
        "update_id IN @UPDATES",
    ),
    (
        "interaction_voice_inputs",
        C("C4 voice originals"),
        "session_id=:s",
    ),
    ("late_original_packets", C("C4 originals"), "session_id=:s"),
    ("general_deliveries", C("C4 deliveries"), "session_id=:s"),
    ("continuity_import_ids", G, ""),
    (
        "engine_flag_returns",
        C("C4 retained returns (core M4)"),
        "chat_id=:c AND thread_id=:t",
    ),
    (
        "engine_flag_return_meta",
        C("C4 retained returns: producer, id, phase, receipts (crosscheck 7c)"),
        "chat_id=:c AND thread_id=:t",
    ),
    (
        "engine_flag_return_refusals",
        C("C4 retained returns a route refused, with their cause (core M4)"),
        "dedup IN (SELECT dedup FROM engine_flag_returns WHERE chat_id=:c AND thread_id=:t)",
    ),
    (
        "engine_flag_return_turns",
        C("C4 the turn that serves a retained consultation (core rewrite entry)"),
        "turn IN (SELECT id FROM turns WHERE session_id=:s)",
    ),
    (
        "engine_flag_history",
        C("C2 C3 history given back to the native session (core M5)"),
        "chat_id=:c AND thread_id=:t",
    ),
    (
        "interaction_results",
        C("C2 C4 results"),
        "local_turn IN @TURNS",
    ),
    (
        "interaction_deliveries",
        C("C4 deliveries"),
        "request_id IN @REQS",
    ),
    (
        "interaction_delivery_parts",
        C("C4 deliveries"),
        "delivery_id IN (SELECT id FROM interaction_deliveries WHERE request_id IN @REQS)",
    ),
    (
        "interaction_delivery_requests",
        C("C4 deliveries"),
        "request_id IN @REQS",
    ),
    (
        "interaction_native_messages",
        C("C2 history"),
        "local_turn IN @TURNS OR native_thread IN @NATIVE",
    ),
    (
        "interaction_message_bindings",
        C("C2 surface addresses"),
        "chat_id=:c AND thread_id=:t",
    ),
    (
        "handoff_messages",
        C("C2 history"),
        "chat_id=:c AND thread_id=:t",
    ),
    ("human_interactions", C("C4 questions"), "session_id=:s"),
    (
        "human_interaction_messages",
        C("C4 questions"),
        "chat_id=:c AND thread_id=:t",
    ),
    (
        "question_messages",
        C("C4 questions"),
        "chat_id=:c AND thread_id=:t",
    ),
    ("question_answers", C("C4 questions"), "turn_id IN @TURNS"),
    (
        "telegram_turn_answers",
        C("C4 receipts"),
        "local_turn IN @TURNS",
    ),
    (
        "topic_publications",
        C("C2 C4 published answers"),
        "session_id=:s",
    ),
    (
        "topic_publication_parts",
        C("C4 published parts"),
        "publication IN @PUBS",
    ),
    (
        "interaction_handoff_acknowledgements",
        C("C4 handoffs"),
        "instruction IN @INSTR",
    ),
    (
        "interaction_handoff_acknowledgement_audience",
        C("C4 handoffs"),
        "publication IN @PUBS",
    ),
    (
        "interaction_handoff_clarifications",
        C("C4 handoffs"),
        "instruction IN @INSTR",
    ),
    (
        "interaction_clarifications",
        C("C4 questions"),
        "question_chat=:c AND question_thread=:t",
    ),
    (
        "conversation_returns",
        C("C4 returns"),
        "source_input IN @INPUTS OR native_thread IN @NATIVE",
    ),
    (
        "gateway_goals",
        C("C5 goals"),
        "chat_id=:c AND thread_id=:t",
    ),
    (
        "interaction_goal_controls",
        C("C5 C8 goal controls"),
        "id IN @CONTROLS",
    ),
    (
        "goal_control_attempt_receipts",
        C("C5 goal controls"),
        "control_id IN @CONTROLS",
    ),
    (
        "interaction_goal_inputs",
        C("C5 goal controls"),
        "control_id IN @CONTROLS",
    ),
    ("goal_retries", C("C5 goals"), "session_id=:s"),
    ("goal_delegations", C("C5 goals"), "request_id IN @SREQ"),
    (
        "arbiter_consultations",
        C("C4 consultations"),
        "(caller_chat=:c AND caller_topic=:t) OR (arbiter_chat=:c AND arbiter_topic=:t)",
    ),
    (
        "interaction_session_requests",
        C("C4 C6 consultations"),
        "id IN @SREQ",
    ),
    (
        "interaction_session_withdrawals",
        C("C4 consultations"),
        "parent_instruction IN @INSTR",
    ),
    (
        "conversation_decisions",
        C("C4 decisions"),
        "entry_session=:s",
    ),
    (
        "interaction_matrix_requests",
        C("C6 reachability"),
        "entry_session=:s",
    ),
    (
        "interaction_matrix_inbox",
        C("C6 reachability"),
        "entry_session=:s",
    ),
    (
        "interaction_matrix_results",
        C("C6 reachability"),
        "request_id IN (SELECT id FROM interaction_matrix_requests WHERE entry_session=:s)",
    ),
    (
        "interaction_workflows",
        C("C5 work in flight"),
        "entry_chat=:c AND entry_topic=:t",
    ),
    (
        "interaction_creations",
        C("C2 conversation creation"),
        "topic_session_id=:s OR (entry_chat=:c AND entry_topic=:t)",
    ),
    (
        "interaction_creation_receipts",
        C("C2 conversation creation"),
        "creation_id IN (SELECT id FROM interaction_creations WHERE topic_session_id=:s OR (entry_chat=:c AND entry_topic=:t))",
    ),
    (
        "interaction_enrollments",
        C("C6 reachability"),
        "session_id=:s OR (entry_chat=:c AND entry_topic=:t)",
    ),
    (
        "tribu_admissions",
        C("C6 reachability"),
        "chat_id=:c AND topic_id=:t",
    ),
    (
        "conversation_matrix_publications",
        C("C7 publications"),
        "entry_session=:s",
    ),
    (
        "conversation_matrix_publication_owed",
        C("C7 publications"),
        "sequence IN (SELECT sequence FROM conversation_matrix_publications WHERE entry_session=:s)",
    ),
    (
        "conversation_matrix_publication_retention",
        C("C7 publications"),
        "entry_session=:s",
    ),
    (
        "interaction_artifacts",
        C("C7 artifacts"),
        "source_session=:s",
    ),
    (
        "interaction_artifact_blobs",
        C("C7 artifacts"),
        "sha256 IN (SELECT sha256 FROM interaction_artifacts WHERE source_session=:s)",
    ),
    (
        "interaction_artifact_audiences",
        C("C7 artifacts"),
        "session_id=:s OR artifact IN (SELECT id FROM interaction_artifacts WHERE source_session=:s)",
    ),
    (
        "interaction_artifact_jobs",
        C("C7 artifacts"),
        "local IN @TURNS",
    ),
    (
        "claude_continuity_seeds",
        C("C3 continuity seeds"),
        "chat_id=:c AND thread_id=:t",
    ),
    (
        "claude_continuity_seed_deliveries",
        C("C3 continuity seeds"),
        "migration_id IN (SELECT migration_id FROM claude_continuity_seeds WHERE chat_id=:c AND thread_id=:t)",
    ),
    (
        "conversation_entry_generations",
        C("C3 native session"),
        "session_id=:s",
    ),
    (
        "claude_native_renewals",
        C("C3 native session"),
        "session_id=:s",
    ),
    (
        "claude_model_activations",
        C("C3 native session"),
        "session_id=:s",
    ),
    (
        "codex_project_lineage",
        C("C3 C11 native session lineage"),
        "session_id=:s",
    ),
    (
        "provider_fallbacks",
        C("C3 native session"),
        "session_id=:s",
    ),
    ("new_topic_harness", C("C3 harness"), "session_id=:s"),
    ("general_quota_refusals", C("C3 C4 quota"), "session_id=:s"),
    (
        "resident_controller_receipts",
        C("C4 controller receipts"),
        "turn_id IN @TURNS",
    ),
    (
        "project_checkpoint_deltas",
        C("C11 project, revision, checkpoint"),
        "session_id=:s",
    ),
    (
        "project_checkpoint_recovery",
        C("C11 checkpoint recovery"),
        "session_id=:s",
    ),
    (
        "interaction_observer_cards",
        C("C11 checkpoint evidence"),
        "session_id=:s",
    ),
    (
        "interaction_observer_attempts",
        C("C11 checkpoint evidence"),
        "session_id=:s",
    ),
    (
        "topic_workspace_migrations",
        C("C12 workspace"),
        "chat_id=:c AND thread_id=:t",
    ),
    (
        "stop_operations",
        C("C8 stop"),
        "EXISTS(SELECT 1 FROM json_each(document,'$.targets') x WHERE json_extract(x.value,'$.key.chat_id')=:c AND json_extract(x.value,'$.key.thread_id')=:t)",
    ),
    ("merge_operations", C("C4 merges"), "origin_session=:s"),
    (
        "merge_legs",
        C("C4 merges"),
        "operation IN (SELECT id FROM merge_operations WHERE origin_session=:s)",
    ),
    ("merge_executions", C("C4 merges"), "local_turn IN @TURNS"),
    ("nexus_requests", C("C6 nexus"), "local_turn IN @TURNS"),
    (
        "nexus_receipts",
        C("C6 nexus"),
        "request_id IN (SELECT id FROM nexus_requests WHERE local_turn IN @TURNS)",
    ),
    ("nexus_executions", C("C6 nexus"), "local_turn IN @TURNS"),
    (
        "nexus_input_context",
        C("C6 nexus"),
        "update_id IN @UPDATES",
    ),
    ("bot_state", C("C5 C8 control state"), "@BOTSTATE"),
    // Rebuildable caches and projections: counted, not carried (§2 proportionality).
    ("integrator_stream", R, "session_id=:s"),
    ("interaction_observer_activity", R, "session_id=:s"),
    ("interaction_observer_checks", R, "session_id=:s"),
    ("topic_projection_turns", R, "local_turn IN @TURNS"),
    ("original_status_lines", R, ""),
    ("original_supervision_status", R, "instruction IN @INSTR"),
    ("original_silence_settled", R, "instruction IN @INSTR"),
    ("telegram_acceptance_reactions", R, ""),
    ("telegram_reaction_lifecycle", R, ""),
    ("telegram_reaction_settlements", R, "local_turn IN @TURNS"),
    ("native_recovery_baseline", R, "native_thread IN @NATIVE"),
    ("native_collections", R, "local_turn IN @TURNS"),
    ("turn_failure_reasons", R, "turn_id IN @TURNS"),
    ("turn_failure_incidents", R, "session_id=:s"),
    ("turn_failure_streaks", R, "chat_id=:c AND thread_id=:t"),
    ("turn_circuit_incidents", R, "chat_id=:c AND thread_id=:t"),
    ("topic_failure_alerts", R, "session_id=:s"),
    ("topic_repetition_replies", R, "chat_id=:c AND thread_id=:t"),
    ("topic_repetition_trips", R, "chat_id=:c AND thread_id=:t"),
    ("goal_failure_observations", R, "session_id=:s"),
    ("mailbox_observations", R, "session_id=:s"),
    ("live_context", R, "chat=:c AND topic=:t"),
    ("direct_topic_turns", R, "local_turn IN @TURNS"),
    // Not owned by one conversation.
    ("app_instance_lock", G, ""),
    ("app_instance_process", G, ""),
    ("audit_log", G, ""),
    ("sqlite_sequence", G, ""),
    ("provider_exhaustion", G, ""),
    ("goal_recovery_alert_outbox", G, ""),
    ("standing_identity_alerts", G, ""),
    ("unopened_incidents", G, ""),
    ("unopened_told", G, ""),
    ("integrator_stream_backfills", G, ""),
    ("conversation_request_order", G, ""),
    ("nexus_bindings", G, ""),
    ("team_tasks", G, ""),
    ("team_task_marks", G, ""),
    ("distribution_jobs", G, ""),
];

/// Who writes a bot_state family, and so which identifier its key carries
/// after the family name. A key is selected for a conversation only through
/// its writer's identifier, never by matching digits in the key text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Writer {
    /// A local turn id ('family:<turn>').
    Turn,
    /// A Telegram update id ('family:<update>').
    Update,
    /// An interaction instruction id, optionally followed by ':<detail>'.
    Instruction,
    /// The conversation's own address ('family:<chat>:<thread>').
    ChatThread,
    /// The paired human and the conversation's session ('family:<human>:<session>').
    HumanSession,
    /// The conversation's session id ('family:<session>').
    Session,
    /// Any prefix, ending with the conversation's address ('...:<chat>:<thread>').
    ChatThreadSuffix,
    /// The human, then the conversation's address ('family:<human>:<chat>:<thread>:...').
    HumanChatThread,
    /// A harness name, then the conversation's session ('family:<harness>:<session>:...').
    HarnessSession,
    /// A native session of this conversation ('family:<native session>').
    Native,
    /// A topic workspace migration id of this conversation.
    Migration,
    /// A stop operation that targets this conversation.
    StopOperation,
    /// A scoped maintenance plan whose entry or targets name this conversation.
    Maintenance,
    /// Process or body state, not owned by one conversation.
    Global,
    /// Cleared at every start (a lease or a draft): never carried.
    Ephemeral,
}

/// Every bot_state family the Gateway writes. A key of an unlisted family
/// stops the export, as an unclassified table does.
const BOT_STATE: &[(&str, Writer)] = &[
    ("execution_root", Writer::Turn),
    ("goal_turn", Writer::Turn),
    ("collector_attachment", Writer::Turn),
    ("foreground_context_local", Writer::Turn),
    ("heartbeat_execution", Writer::Turn),
    ("stopped_turn", Writer::Turn),
    ("person_stopped_turn", Writer::Turn),
    ("interaction_presentation_gap", Writer::Turn),
    ("claude_console_unreleased", Writer::Turn),
    ("claude_loop_guard_stop", Writer::Turn),
    ("workflow_return_local", Writer::Turn),
    ("stop_input_epoch", Writer::Update),
    ("held_original_notice", Writer::Instruction),
    // Crosscheck 7d: an instruction R3 carried back under its topic's Stop.
    ("stop_held_carry", Writer::Instruction),
    ("choice_waits", Writer::Instruction),
    ("stalled_queue_seen", Writer::Instruction),
    ("original_delivery", Writer::Instruction),
    ("delivery_failure_notice", Writer::Instruction),
    ("goal_intent", Writer::ChatThread),
    ("session_title_owner", Writer::ChatThread),
    ("engine_flag_born", Writer::ChatThread),
    ("topic_catalog", Writer::ChatThread),
    ("console_health_notices", Writer::ChatThread),
    ("goal_attribution", Writer::ChatThread),
    ("claude_goal_condition", Writer::ChatThread),
    ("native_writer_hold", Writer::ChatThread),
    ("tribu_thread", Writer::ChatThread),
    ("tribu_pause", Writer::ChatThread),
    ("handoff_notice", Writer::ChatThread),
    ("heartbeat_control", Writer::HumanSession),
    ("heartbeat_producer", Writer::HumanSession),
    ("heartbeat_resources", Writer::HumanSession),
    ("heartbeat_window_renewal", Writer::HumanSession),
    ("heartbeat_production_recovery", Writer::HumanSession),
    ("native_recovery_warned", Writer::Session),
    ("goal_rearm_guard", Writer::ChatThread),
    ("forum_cleanup", Writer::ChatThread),
    ("stop_notice", Writer::ChatThreadSuffix),
    ("goal_recovery_policy", Writer::ChatThreadSuffix),
    ("archive_console_release", Writer::ChatThreadSuffix),
    ("portable_goal_control", Writer::HumanChatThread),
    ("provider_quota_notice", Writer::HarnessSession),
    ("fork_notice", Writer::Native),
    ("portable_rollout_deferred", Writer::Instruction),
    // A collector reattachment receipt of an uncertain original
    // ('original_reattach:<instruction>', store/original_delivery.rs).
    ("original_reattach", Writer::Instruction),
    // Chat-wide forum synchronisation state.
    ("forum_sync_cooldown", Writer::Global),
    ("forum_sync_error", Writer::Global),
    ("topic_workspace_settled", Writer::Migration),
    ("stop_restart", Writer::StopOperation),
    ("stop_transaction", Writer::StopOperation),
    ("scoped_maintenance", Writer::Maintenance),
    // 'active_session:<user>:<chat>' selects a topic across a whole chat.
    ("active_session", Writer::Global),
    ("stop_admission_epoch", Writer::Global),
    ("silence_supervision", Writer::Global),
    // `/stop all` reaches every conversation of the host.
    ("stop_all", Writer::Global),
    ("unsent_message_notice", Writer::Global),
    ("last_update_id", Writer::Global),
    ("telegram_identity", Writer::Global),
    ("telegram_entry_projection", Writer::Global),
    ("portable_rollout", Writer::Global),
    ("original_delivery_activated_at", Writer::Global),
    ("goal_recovery_backend", Writer::Global),
    ("heartbeat_sysops", Writer::Global),
    // Who produces the heartbeat in this store while a conversation moves: the
    // store it moves to starts without the hold.
    ("heartbeat_migration_hold", Writer::Global),
    ("heartbeat_migration_hold_generation", Writer::Global),
    ("private_projection", Writer::Global),
    ("private_projection_superseded_input", Writer::Global),
    ("private_projection_superseded_adapter", Writer::Global),
    // The retained input and adapter of the owner's private projection
    // ('...:<chat>:<session>'), as `private_projection` itself: the body's
    // projection, never carried with a conversation.
    ("private_projection_input", Writer::Global),
    ("private_projection_adapter", Writer::Global),
    // The same receipt, input and adapter for the owner's repair of alerts.
    ("alerts_repair", Writer::Global),
    ("alerts_repair_input", Writer::Global),
    ("alerts_repair_adapter", Writer::Global),
    // Digest-keyed projection cursors: rebuildable, not attributable by key.
    ("interaction-companion", Writer::Global),
    ("matrix-inbox-cursor", Writer::Global),
    ("command_activity", Writer::Ephemeral),
    ("interaction-response-draft", Writer::Ephemeral),
];

fn bot_state_family(key: &str) -> &str {
    key.split_once(':').map_or(key, |(family, _)| family)
}

/// The bot_state selection for one conversation, built from BOT_STATE.
fn bot_state_filter() -> String {
    let family = "(CASE WHEN instr(key,':')>0 THEN substr(key,1,instr(key,':')-1) ELSE key END)";
    let rest = "substr(key,instr(key,':')+1)";
    let names = |writer: Writer| {
        BOT_STATE
            .iter()
            .filter(|(_, w)| *w == writer)
            .map(|(name, _)| format!("'{name}'"))
            .collect::<Vec<_>>()
            .join(",")
    };
    format!(
        "instr(key,':')>0 AND (\
         ({family} IN ({turn}) AND {rest} IN {turns}) \
         OR ({family} IN ({update}) AND {rest} IN {updates}) \
         OR ({family} IN ({instruction}) AND (CASE WHEN instr({rest},':')>0 THEN substr({rest},1,instr({rest},':')-1) ELSE {rest} END) IN (SELECT id FROM interaction_instructions WHERE session_id=:s UNION SELECT id FROM conversation_inputs WHERE session_id=:s)) \
         OR ({family} IN ({chat_thread}) AND {rest}=CAST(:c AS TEXT)||':'||CAST(:t AS TEXT)) \
         OR ({family} IN ({human_session}) AND {rest}=CAST(:h AS TEXT)||':'||CAST(:s AS TEXT)) \
         OR ({family} IN ({session}) AND {rest}=CAST(:s AS TEXT)) \
         OR ({family} IN ({chat_suffix}) AND key LIKE '%:'||CAST(:c AS TEXT)||':'||CAST(:t AS TEXT)) \
         OR ({family} IN ({human_chat}) AND {rest} LIKE CAST(:h AS TEXT)||':'||CAST(:c AS TEXT)||':'||CAST(:t AS TEXT)||':%') \
         OR ({family} IN ({harness_session}) AND substr({rest},instr({rest},':')+1) LIKE CAST(:s AS TEXT)||':%') \
         OR ({family} IN ({native}) AND {rest} IN @NATIVE) \
         OR ({family} IN ({migration}) AND {rest} IN (SELECT id FROM topic_workspace_migrations WHERE chat_id=:c AND thread_id=:t)) \
         OR ({family} IN ({stop}) AND {rest} IN (SELECT id FROM stop_operations WHERE EXISTS(SELECT 1 FROM json_each(document,'$.targets') x WHERE json_extract(x.value,'$.key.chat_id')=:c AND json_extract(x.value,'$.key.thread_id')=:t))) \
         OR ({family} IN ({maintenance}) AND json_valid(value) AND ((json_extract(value,'$.entry.chat_id')=:c AND json_extract(value,'$.entry.thread_id')=:t) OR EXISTS(SELECT 1 FROM json_each(value,'$.targets') x WHERE json_extract(x.value,'$.target.chat_id')=:c AND json_extract(x.value,'$.target.thread_id')=:t))))",
        turn = names(Writer::Turn),
        turns = "(SELECT CAST(id AS TEXT) FROM turns WHERE session_id=:s)",
        update = names(Writer::Update),
        updates =
            "(SELECT CAST(update_id AS TEXT) FROM incoming_updates WHERE update_id IN @UPDATES)",
        instruction = names(Writer::Instruction),
        chat_thread = names(Writer::ChatThread),
        human_session = names(Writer::HumanSession),
        session = names(Writer::Session),
        chat_suffix = names(Writer::ChatThreadSuffix),
        human_chat = names(Writer::HumanChatThread),
        harness_session = names(Writer::HarnessSession),
        native = names(Writer::Native),
        migration = names(Writer::Migration),
        stop = names(Writer::StopOperation),
        maintenance = names(Writer::Maintenance),
    )
}

/// In the tests every store refuses a key of a family that BOT_STATE does not
/// name when it is written, so a new one cannot stop an export later.
#[cfg(test)]
pub(crate) fn refuse_unclassified_bot_state(conn: &Connection) -> Result<()> {
    let names = BOT_STATE
        .iter()
        .map(|(name, _)| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(",");
    conn.execute_batch(&format!(
        "CREATE TEMP TRIGGER unclassified_bot_state BEFORE INSERT ON main.bot_state
         WHEN (CASE WHEN instr(NEW.key,':')>0 THEN substr(NEW.key,1,instr(NEW.key,':')-1) ELSE NEW.key END)
              NOT IN ({names})
         BEGIN SELECT RAISE(ABORT,'bot_state family not in continuity::BOT_STATE'); END;"
    ))?;
    Ok(())
}

/// Every bot_state family in the store must be classified.
fn unclassified_bot_state(conn: &Connection) -> Result<Vec<String>> {
    let keys = conn
        .prepare("SELECT key FROM bot_state")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut unknown: Vec<String> = keys
        .iter()
        .map(|k| bot_state_family(k).to_owned())
        .filter(|f| !BOT_STATE.iter().any(|(name, _)| name == f))
        .collect();
    unknown.sort();
    unknown.dedup();
    Ok(unknown)
}

/// Id sets the filters share. Expanded until no token remains.
const SETS: &[(&str, &str)] = &[
    (
        "@UPDATES",
        "(SELECT update_id FROM incoming_updates WHERE turn_id IN @TURNS OR (COALESCE(json_extract(payload_json,'$.message.chat.id'),json_extract(payload_json,'$.callback_query.message.chat.id'))=:c AND COALESCE(json_extract(payload_json,'$.message.message_thread_id'),json_extract(payload_json,'$.callback_query.message.message_thread_id'),0)=:t))",
    ),
    ("@TURNS", "(SELECT id FROM turns WHERE session_id=:s)"),
    (
        "@NATIVE",
        "(SELECT codex_thread_id FROM sessions WHERE id=:s AND codex_thread_id IS NOT NULL UNION SELECT native_thread_id FROM turns WHERE session_id=:s AND native_thread_id IS NOT NULL)",
    ),
    (
        "@INPUTS",
        "(SELECT id FROM conversation_inputs WHERE session_id=:s)",
    ),
    (
        "@INSTR",
        "(SELECT id FROM interaction_instructions WHERE session_id=:s)",
    ),
    (
        "@REQS",
        "(SELECT id FROM interaction_requests WHERE session_id=:s)",
    ),
    (
        "@PUBS",
        "(SELECT id FROM topic_publications WHERE session_id=:s)",
    ),
    (
        "@CONTROLS",
        "(SELECT id FROM interaction_goal_controls WHERE (target_chat=:c AND target_topic=:t) OR (entry_chat=:c AND entry_topic=:t))",
    ),
    (
        "@SREQ",
        "(SELECT id FROM interaction_session_requests WHERE (caller_chat=:c AND caller_topic=:t) OR parent_instruction IN @INSTR OR target_instruction IN @INSTR)",
    ),
];

fn expand(filter: &str) -> String {
    let mut sql = filter.replace("@BOTSTATE", &bot_state_filter());
    while sql.contains('@') {
        let before = sql.clone();
        for (token, set) in SETS {
            sql = sql.replace(token, set);
        }
        assert_ne!(before, sql, "unknown id set in continuity filter");
    }
    sql
}

/// Which conversation to export.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Selector {
    Topic { chat: i64, thread: i64 },
    Session(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Conversation {
    session: i64,
    chat: i64,
    thread: i64,
    human: i64,
}

/// Open a store for reading only. The connection cannot write, and every read
/// of one export happens inside one transaction (one consistent snapshot).
fn open_read_only(path: &Path) -> Result<Connection> {
    ensure!(path.is_file(), "No store at {}", path.display());
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("Could not open {} read-only", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    conn.pragma_update(None, "query_only", "ON")?;
    Ok(conn)
}

fn conversations(conn: &Connection, selector: Option<Selector>) -> Result<Vec<Conversation>> {
    let (sql, a, b) = match selector {
        None => (
            "SELECT id,chat_id,thread_id,creator_user_id FROM sessions WHERE ?1=?2 ORDER BY id",
            0,
            0,
        ),
        Some(Selector::Session(id)) => (
            "SELECT id,chat_id,thread_id,creator_user_id FROM sessions WHERE id=?1 AND ?2=0",
            id,
            0,
        ),
        Some(Selector::Topic { chat, thread }) => (
            "SELECT id,chat_id,thread_id,creator_user_id FROM sessions WHERE chat_id=?1 AND thread_id=?2",
            chat,
            thread,
        ),
    };
    let mut statement = conn.prepare(sql)?;
    let rows = statement
        .query_map([a, b], |r| {
            Ok(Conversation {
                session: r.get(0)?,
                chat: r.get(1)?,
                thread: r.get(2)?,
                human: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if selector.is_some() {
        ensure!(
            rows.len() == 1,
            "No single conversation matches the selection"
        );
    }
    Ok(rows)
}

fn value_of(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(v) => json!(v),
        ValueRef::Real(v) => json!({ "$real": v.to_string() }),
        ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) => json!(text),
            Err(_) => json!({ "$text_bytes": B64.encode(bytes) }),
        },
        ValueRef::Blob(bytes) => json!({ "$blob": B64.encode(bytes) }),
    }
}

fn sql_of(value: &Value) -> Result<rusqlite::types::Value> {
    use rusqlite::types::Value as V;
    Ok(match value {
        Value::Null => V::Null,
        Value::Number(n) => V::Integer(n.as_i64().context("Non-integer number in a bundle row")?),
        Value::String(s) => V::Text(s.clone()),
        Value::Object(o) => match (o.get("$real"), o.get("$blob"), o.get("$text_bytes")) {
            (Some(Value::String(r)), None, None) => V::Real(r.parse()?),
            (None, Some(Value::String(b)), None) => V::Blob(B64.decode(b)?),
            // Text that was not UTF-8 in the source keeps its exact bytes.
            (None, None, Some(Value::String(b))) => V::Blob(B64.decode(b)?),
            _ => bail!("Unknown cell encoding in a bundle row"),
        },
        _ => bail!("Unknown cell in a bundle row"),
    })
}

fn bind(statement: &mut rusqlite::Statement<'_>, c: &Conversation) -> Result<()> {
    for (name, value) in [
        (":s", c.session),
        (":c", c.chat),
        (":t", c.thread),
        (":h", c.human),
    ] {
        if let Some(index) = statement.parameter_index(name)? {
            statement.raw_bind_parameter(index, value)?;
        }
    }
    Ok(())
}

fn digest(value: &impl serde::Serialize) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("serializable"))
    )
}

struct StoreTable {
    columns: Vec<String>,
    pk: Vec<String>,
}

fn store_tables(conn: &Connection) -> Result<BTreeMap<String, StoreTable>> {
    let names = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut tables = BTreeMap::new();
    for name in names {
        let mut info = conn.prepare("SELECT name,pk FROM pragma_table_info(?1) ORDER BY cid")?;
        let columns = info
            .query_map([&name], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut pk = columns
            .iter()
            .filter(|(_, k)| *k > 0)
            .map(|(n, k)| (*k, n.clone()))
            .collect::<Vec<_>>();
        pk.sort();
        tables.insert(
            name,
            StoreTable {
                columns: columns.into_iter().map(|(n, _)| n).collect(),
                pk: pk.into_iter().map(|(_, n)| n).collect(),
            },
        );
    }
    Ok(tables)
}

fn rule_of(table: &str) -> Option<(Class, &'static str)> {
    RULES
        .iter()
        .find(|(name, _, _)| *name == table)
        .map(|(_, class, filter)| (*class, *filter))
}

type Rows = (Map<String, Value>, Map<String, Value>);

/// Read one conversation's rows. Returns (carried tables, rebuildable counts).
fn read_rows(
    conn: &Connection,
    tables: &BTreeMap<String, StoreTable>,
    c: &Conversation,
) -> Result<Rows> {
    let mut carried = Map::new();
    let mut rebuildable = Map::new();
    for (name, table) in tables {
        let Some((class, filter)) = rule_of(name) else {
            if name.starts_with("sqlite_") {
                continue;
            }
            bail!(
                "Unclassified store table {name}: classify it in continuity::RULES before exporting"
            );
        };
        match class {
            Class::Global => {}
            Class::Rebuildable => {
                let count = if filter.is_empty() {
                    Value::Null
                } else {
                    let mut statement = conn.prepare(&format!(
                        "SELECT count(*) FROM \"{name}\" WHERE {}",
                        expand(filter)
                    ))?;
                    bind(&mut statement, c)?;
                    let mut rows = statement.raw_query();
                    json!(rows.next()?.context("count")?.get::<_, i64>(0)?)
                };
                rebuildable.insert(name.clone(), count);
            }
            Class::Contract(item) => {
                if name == "bot_state" {
                    let unknown = unclassified_bot_state(conn)?;
                    ensure!(
                        unknown.is_empty(),
                        "Unclassified bot_state families {unknown:?}: classify them in continuity::BOT_STATE before exporting"
                    );
                }
                let columns = table
                    .columns
                    .iter()
                    .map(|c| format!("\"{c}\""))
                    .collect::<Vec<_>>()
                    .join(",");
                let mut statement = conn.prepare(&format!(
                    "SELECT {columns} FROM \"{name}\" WHERE {}",
                    expand(filter)
                ))?;
                bind(&mut statement, c)?;
                let mut out = Vec::new();
                let mut rows = statement.raw_query();
                while let Some(row) = rows.next()? {
                    out.push(Value::Array(
                        (0..table.columns.len())
                            .map(|i| row.get_ref(i).map(value_of))
                            .collect::<rusqlite::Result<Vec<_>>>()?,
                    ));
                }
                out.sort_by_cached_key(|row| serde_json::to_string(row).expect("row"));
                let body = json!({"columns": table.columns, "rows": out});
                carried.insert(
                    name.clone(),
                    json!({
                        "contract": item, "columns": table.columns, "pk": table.pk,
                        "rows": out, "sha256": digest(&body),
                    }),
                );
            }
        }
    }
    Ok((carried, rebuildable))
}

/// Rows of one carried table as column maps.
fn rows_of(tables: &Map<String, Value>, table: &str) -> Vec<Map<String, Value>> {
    let Some(t) = tables.get(table) else {
        return Vec::new();
    };
    let columns = t["columns"].as_array().cloned().unwrap_or_default();
    t["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            columns
                .iter()
                .zip(row.as_array().into_iter().flatten())
                .map(|(c, v)| (c.as_str().unwrap_or_default().to_owned(), v.clone()))
                .collect()
        })
        .collect()
}

fn parsed(value: Option<&Value>) -> Value {
    match value {
        Some(Value::String(s)) if s.starts_with('{') || s.starts_with('[') => {
            serde_json::from_str(s).unwrap_or(Value::Null)
        }
        _ => Value::Null,
    }
}

fn text_digest(value: Option<&Value>) -> Value {
    match value.and_then(Value::as_str) {
        Some(text) => json!(format!("{:x}", Sha256::digest(text.as_bytes()))),
        None => Value::Null,
    }
}

/// Every retained file reference ('file_id', 'sha256', 'size') in a JSON document.
fn file_references(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(o) => {
            if let (Some(Value::String(sha)), true, true) = (
                o.get("sha256"),
                o.contains_key("file_id"),
                o.contains_key("size"),
            ) {
                if sha.len() == 64
                    && sha
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                {
                    out.insert(sha.clone());
                }
            }
            o.values().for_each(|v| file_references(v, out));
        }
        Value::Array(a) => a.iter().for_each(|v| file_references(v, out)),
        Value::String(s) if s.starts_with('{') || s.starts_with('[') => {
            if let Ok(inner) = serde_json::from_str::<Value>(s) {
                file_references(&inner, out);
            }
        }
        _ => {}
    }
}

fn sidecar(store: &Path, kind: &str) -> PathBuf {
    PathBuf::from(format!("{}.{kind}", store.display()))
}

fn git_head(dir: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--verify", "HEAD"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The workspace as it is on disk: path, existence, and the Git revision of the
/// folder and of each direct checkout in it (read without taking Git locks).
fn workspace_view(path: Option<&str>) -> Value {
    let Some(path) = path else { return Value::Null };
    let dir = Path::new(path);
    let mut checkouts = BTreeMap::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten().take(256) {
            let p = entry.path();
            if p.join(".git").exists() {
                checkouts.insert(
                    entry.file_name().to_string_lossy().into_owned(),
                    json!(git_head(&p)),
                );
            }
        }
    }
    json!({"path": path, "exists": dir.is_dir(), "head": git_head(dir), "checkouts": checkouts})
}

/// The engine-neutral outcome of an original, whatever the engine calls its phase:
/// settled (answered or handed on), held (by a stop), in_flight, retained_unsent
/// (proven not sent), uncertain (exposed, outcome unknown), refused or interrupted.
fn outcome(state: Option<&Value>) -> String {
    let state = state.and_then(Value::as_str).unwrap_or_default();
    match state {
        "handled" | "settled" | "accepted" | "routed" | "claude_replied" | "matrix_replied"
        | "foreground" => "settled",
        // Handed to the engine flag's journal for the owning engine (M4).
        "stop_held" | "journaled" => "held",
        "undetermined" | "uncertain" | "preparation_unconfirmed" => "uncertain",
        "retained_unsent" => "retained_unsent",
        "claude_rejected" => "refused",
        "cancelled" | "withdrawn" => "cancelled",
        "interruption" => "interrupted",
        "received"
        | "processing"
        | "queued"
        | "steering"
        | "answering"
        | "started"
        | "retained"
        | "sending"
        | "preparing"
        | "awaiting_target"
        | "foreground_captured"
        | "matrix_received"
        | "matrix_requested" => "in_flight",
        other => return format!("other:{other}"),
    }
    .into()
}

/// The engine-neutral view of a conversation (§2.1 rule 3): what the human,
/// the daimon and the harness can rely on, without table shapes.
fn contract_view(
    c: &Conversation,
    t: &Map<String, Value>,
    files: &BTreeMap<String, Value>,
    native_goals: &Value,
) -> Value {
    let session = rows_of(t, "sessions")
        .into_iter()
        .next()
        .unwrap_or_default();
    let turns = rows_of(t, "turns");
    let mut originals = Vec::new();
    for input in rows_of(t, "conversation_inputs") {
        let doc = parsed(input.get("doc"));
        let mut refs = BTreeSet::new();
        file_references(&doc, &mut refs);
        let id = input
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let voice = doc.get("voice").filter(|v| v.is_object()).map(|v| {
            let transcribed = v.get("transcription").is_some_and(Value::is_object);
            json!({
                "audio_sha256": v["audio_sha256"], "mime": v["mime"],
                "transcript_sha256": if transcribed { text_digest(doc.get("text")) } else { Value::Null },
                "transcriber": v["transcription"]["configured_transcriber"],
                "capture_id": v["transcription"]["capture_id"],
                "clip_carried": files.contains_key(&format!("voice/{id}")) || refs.contains(v["audio_sha256"].as_str().unwrap_or_default()),
            })
        });
        originals.push(json!({
            "ref": format!("conversation:{id}"),
            "author": input.get("human_id"), "state": input.get("phase"), "outcome": outcome(input.get("phase")),
            "retired": input.get("retired"),
            "text_sha256": text_digest(doc.get("text")),
            "files": refs, "voice": voice,
        }));
    }
    let mut telegram_messages = BTreeMap::<String, u64>::new();
    for update in rows_of(t, "incoming_updates") {
        let payload = parsed(update.get("payload_json"));
        let message = payload
            .get("message")
            .or_else(|| payload.pointer("/callback_query/message"))
            .cloned()
            .unwrap_or_default();
        let kind = if payload.get("callback_query").is_some_and(|c| !c.is_null()) {
            "callback"
        } else if message.get("voice").is_some() {
            "voice"
        } else if message.get("document").is_some() || message.get("photo").is_some() {
            "file"
        } else {
            "text"
        };
        if payload.get("message").is_some() {
            if let Some(id) = message.get("message_id") {
                *telegram_messages.entry(id.to_string()).or_default() += 1;
            }
        }
        let mut refs = BTreeSet::new();
        file_references(&payload, &mut refs);
        originals.push(json!({
            "ref": format!("telegram:{}", update.get("update_id").cloned().unwrap_or_default()),
            "message": message.get("message_id"), "kind": kind,
            // A button press is authored by the human who pressed it, not by
            // the bot that published the message carrying the button.
            "author": payload.pointer("/callback_query/from/id").or_else(|| message.pointer("/from/id")),
            "state": update.get("status"), "outcome": outcome(update.get("status")),
            "text_sha256": text_digest(message.get("text").or_else(|| message.get("caption"))),
            "files": refs,
        }));
    }
    let duplicated: Vec<_> = telegram_messages
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(m, _)| m)
        .collect();
    let history = turns
        .iter()
        .map(|r| {
            json!([
                r.get("id"),
                r.get("status"),
                text_digest(r.get("prompt")),
                text_digest(r.get("assistant_text"))
            ])
        })
        .collect::<Vec<_>>();
    let native = native_reference(&session, &turns, t);
    let mut goals = rows_of(t, "gateway_goals")
        .into_iter()
        .map(|g| json!({
            "kind": "gateway", "state": "observed", "objective_sha256": text_digest(g.get("objective")),
            "status": g.get("status"), "paused": g.get("status").and_then(Value::as_str) == Some("paused"),
            "spend_rounds": g.get("rounds"),
        }))
        .collect::<Vec<_>>();
    goals.extend(native_goal(c, &native, t, native_goals));
    let consultations = rows_of(t, "arbiter_consultations")
        .into_iter()
        .map(|a| {
            let caller = a.get("caller_chat") == Some(&json!(c.chat))
                && a.get("caller_topic") == Some(&json!(c.thread));
            json!({
                "ref": a.get("request_id"), "role": if caller { "caller" } else { "arbiter" },
                "pending": a.get("answered_at").is_none_or(Value::is_null),
                "reason_sha256": text_digest(a.get("reason")),
            })
        })
        .collect::<Vec<_>>();
    // A consultation's engine-neutral state: pending until its result returns
    // to the caller, returned, or withdrawn by its caller.
    let requests = rows_of(t, "interaction_session_requests")
        .into_iter()
        .map(|r| {
            let phase = r.get("phase").and_then(Value::as_str).unwrap_or_default();
            let state = match phase {
                "requested" => "pending".to_owned(),
                "returned" => "returned".to_owned(),
                "withdrawn" => "withdrawn".to_owned(),
                other => format!("other:{other}"),
            };
            json!({"ref": r.get("id"), "phase": phase, "state": state,
                "caller": {"chat": r.get("caller_chat"), "thread": r.get("caller_topic")},
                "target_instruction": r.get("target_instruction")})
        })
        .collect::<Vec<_>>();
    // Work handed to this conversation (routed originals, requests, returns).
    let work = rows_of(t, "interaction_instructions")
        .into_iter()
        .map(|i| json!({"ref": i.get("id"), "outcome": outcome(i.get("phase"))}))
        .collect::<Vec<_>>();
    let results = rows_of(t, "interaction_results")
        .into_iter()
        .map(|r| json!({"ref": r.get("id"), "turn": r.get("local_turn"), "body_sha256": text_digest(r.get("body"))}))
        .collect::<Vec<_>>();
    // Every execution attempt with what it kept: the native session, the
    // account scope it ran under, and the usage observed for it.
    let attempts = turns
        .iter()
        .map(|r| json!({"turn": r.get("id"), "status": r.get("status"), "harness": r.get("execution_harness"),
            "native_session": r.get("native_thread_id"), "account_scope": r.get("execution_native_scope"),
            "observed_usage": parsed(r.get("native_session_usage"))}))
        .collect::<Vec<_>>();
    let checkpoints = rows_of(t, "project_checkpoint_deltas");
    let revision = checkpoints
        .iter()
        .filter_map(|r| r.get("revision").and_then(Value::as_i64))
        .max();
    let links = checkpoints
        .iter()
        .filter(|r| r.get("revision").and_then(Value::as_i64) == revision)
        .map(|r| {
            let doc = parsed(r.get("doc"));
            let link = doc.pointer("/delta/link").or_else(|| doc.get("link")).cloned().unwrap_or_default();
            json!({"project": link["project"], "repository": link["repository"], "commit": link["commit"]})
        })
        .collect::<Vec<_>>();
    let stops = rows_of(t, "stop_operations")
        .into_iter()
        .map(|s| json!({"ref": s.get("id"), "phase": s.get("phase")}))
        .collect::<Vec<_>>();
    let folder = session
        .get("topic_folder")
        .and_then(Value::as_str)
        .or_else(|| session.get("cwd").and_then(Value::as_str));
    json!({
        "surface": {"chat": c.chat, "thread": c.thread, "human": c.human},
        "native": native,
        "originals": originals,
        "duplicated_telegram_messages": duplicated,
        "history": {"turns": turns.len(), "sha256": digest(&history),
            "published_answers": rows_of(t, "topic_publications").len(),
            "deliveries": rows_of(t, "interaction_deliveries").len()},
        "goals": goals,
        "goal_controls": rows_of(t, "interaction_goal_controls").len(),
        "consultations": consultations,
        "session_requests": requests,
        "work": work,
        "results": results,
        "attempts": attempts,
        "project": {"revision": revision, "links": links, "recovery": !rows_of(t, "project_checkpoint_recovery").is_empty()},
        "workspace": workspace_view(folder),
        "stop": stops,
        "reachability": {"enrollments": rows_of(t, "interaction_enrollments").len(),
            "tribe_admissions": rows_of(t, "tribu_admissions").len(),
            "matrix_requests": rows_of(t, "interaction_matrix_requests").len()},
        "published": {"artifacts": rows_of(t, "interaction_artifacts").len(),
            "matrix_publications": rows_of(t, "conversation_matrix_publications").len()},
    })
}

/// The conversation's effective native session: the one its latest turn
/// with a native receipt ran on, with the harness recorded on that turn. The
/// session's recorded Codex thread and selected harness are kept beside it,
/// and any disagreement is recorded (M0: such a conversation is held before
/// it moves).
fn native_reference(
    session: &Map<String, Value>,
    turns: &[Map<String, Value>],
    t: &Map<String, Value>,
) -> Value {
    let latest = turns
        .iter()
        .filter(|r| r.get("native_thread_id").is_some_and(|v| !v.is_null()))
        .max_by_key(|r| r.get("id").and_then(Value::as_i64));
    let codex = session.get("codex_thread_id").filter(|v| !v.is_null());
    let selected = session.get("selection_harness").filter(|v| !v.is_null());
    let effective = match latest {
        Some(turn) => json!({
            "harness": turn.get("execution_harness"), "session": turn.get("native_thread_id"),
            "scope": turn.get("execution_native_scope"), "source": "latest_native_turn",
        }),
        None if codex.is_some() => json!({
            "harness": "codex", "session": codex, "scope": null, "source": "session_codex_thread",
        }),
        None => Value::Null,
    };
    let mut discrepancies = Vec::new();
    let harness = effective["harness"].as_str();
    if let (Some(selected), Some(harness)) = (selected.and_then(Value::as_str), harness) {
        if selected != harness {
            discrepancies.push(
                json!({"field": "selection_harness", "recorded": selected, "effective": harness}),
            );
        }
    }
    if harness == Some("codex") {
        if let Some(codex) = codex {
            if Some(codex) != effective.get("session") {
                discrepancies.push(json!({"field": "codex_thread_id", "recorded": codex, "effective": effective["session"]}));
            }
        }
    }
    let seeds = rows_of(t, "claude_continuity_seeds");
    json!({
        "effective": effective,
        "recorded": {"codex_thread_id": codex, "selection_harness": selected},
        "discrepancies": discrepancies,
        "continuity_seeds": {
            "total": seeds.len(),
            "pending": seeds.iter().filter(|s| s.get("state").and_then(Value::as_str) == Some("pending")).count(),
        },
        // A turn of this conversation is running now (C8: the human can see it stop).
        "running": session.get("busy").and_then(Value::as_i64) == Some(1),
    })
}

/// The native goal of the effective native session. Its state lives in the
/// harness; it is read through the adapter's supported goal read and passed
/// in as 'native_goals' (by native session). Without that read it is
/// 'unknown', never 'no goal'. Gateway's own evidence about it (goal intent,
/// attribution, Claude goal condition, goal controls) is listed beside it.
fn native_goal(
    c: &Conversation,
    native: &Value,
    t: &Map<String, Value>,
    native_goals: &Value,
) -> Option<Value> {
    let session = native["effective"]["session"].as_str()?;
    let address = format!("{}:{}", c.chat, c.thread);
    let evidence: Vec<Value> = rows_of(t, "bot_state")
        .into_iter()
        .filter_map(|r| {
            let key = r.get("key")?.as_str()?;
            let family = bot_state_family(key);
            (matches!(
                family,
                "goal_intent" | "goal_attribution" | "claude_goal_condition"
            ) && key.ends_with(&address))
            .then(|| json!(family))
        })
        .collect();
    let controls = rows_of(t, "interaction_goal_controls");
    let mut goal = json!({
        "kind": "native", "harness": native["effective"]["harness"], "native_session": session,
        "store_evidence": {"families": evidence, "goal_controls": controls.len()},
    });
    match native_goals
        .get(session)
        .map(|read| adapter_goal(read, session, &native["effective"]["harness"]))
    {
        Some(Ok(None)) => {
            goal["state"] = json!("observed");
            goal["status"] = json!("none");
        }
        Some(Ok(Some(read))) => {
            goal["state"] = json!("observed");
            goal["status"] = read["status"].clone();
            goal["paused"] = json!(read["status"] == "paused");
            goal["objective_sha256"] = text_digest(read.get("objective"));
            goal["token_budget"] = read["tokenBudget"].clone();
            goal["tokens_used"] = read["tokensUsed"].clone();
            goal["time_used_seconds"] = read["timeUsedSeconds"].clone();
        }
        // A read that does not match the adapter's contract is no observation.
        Some(Err(reason)) => {
            goal["state"] = json!("unknown");
            goal["reason"] = json!(format!("invalid adapter goal read: {reason}"));
        }
        None => {
            goal["state"] = json!("unknown");
            goal["reason"] = json!(
                "the native goal lives in the harness session; read it through the adapter's goal read"
            );
        }
    }
    Some(goal)
}

/// An adapter goal read checked against its contract: Ok(None) only for the
/// explicit "no goal" ({"goal": null}), Ok(Some(goal)) for a goal with a
/// recognised status, an objective and its accounting fields, Err otherwise.
fn adapter_goal<'a>(
    read: &'a Value,
    session: &str,
    harness: &Value,
) -> Result<Option<&'a Value>, String> {
    let Some(goal) = read.as_object().and_then(|r| r.get("goal")) else {
        return Err("no goal field".into());
    };
    if goal.is_null() {
        return Ok(None);
    }
    let fields = goal.as_object().ok_or("the goal is not an object")?;
    let status = fields
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let claude = harness == "claude";
    let known: &[&str] = if claude {
        &["active", "paused", "complete", "cleared", "failed"]
    } else {
        // ThreadGoalGetResponse (codex app-server): its six goal states.
        &[
            "active",
            "paused",
            "blocked",
            "usageLimited",
            "budgetLimited",
            "complete",
        ]
    };
    if !known.contains(&status) {
        return Err(format!("unrecognised status {status:?}"));
    }
    if fields
        .get("objective")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        return Err("no objective".into());
    }
    let integer = |key: &str| fields.get(key).is_some_and(Value::is_i64);
    let integer_or_null = |key: &str| fields.get(key).is_some_and(|v| v.is_i64() || v.is_null());
    if claude {
        // Claude's transcript read: no budget, accounting when recorded.
        if fields.get("source").and_then(Value::as_str) != Some("claude-transcript")
            || !["tokenBudget", "tokensUsed", "timeUsedSeconds"]
                .iter()
                .all(|k| integer_or_null(k))
        {
            return Err("not a Claude transcript goal read".into());
        }
    } else if fields.get("threadId").and_then(Value::as_str) != Some(session)
        || !integer("tokensUsed")
        || !integer("timeUsedSeconds")
        || !integer_or_null("tokenBudget")
    {
        return Err("not a goal read of this thread with its accounting".into());
    }
    Ok(Some(goal))
}

/// Where the voice clips that left the store are looked for, and the list of
/// those that were already missing when somebody measured it, before the move.
#[derive(Clone, Copy, Default)]
pub(crate) struct Media<'a> {
    pub(crate) archive: Option<&'a Path>,
    pub(crate) missing: Option<&'a AlreadyMissing>,
}

/// What the source lacked before its move does not stop it (SabioFable,
/// 2026-12-24): an exact list, each clip by its capture and its digest, with
/// the date of the measure. A clip that is missing and is not in it is a loss.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct AlreadyMissing {
    pub(crate) measured_at: String,
    pub(crate) items: Vec<MissingClip>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct MissingClip {
    #[serde(rename = "ref")]
    pub(crate) id: String,
    pub(crate) sha256: String,
}

impl AlreadyMissing {
    fn read(path: &Path) -> Result<Self> {
        let list: Self = serde_json::from_slice(&std::fs::read(path)?)
            .with_context(|| format!("{} is not a list of missing clips", path.display()))?;
        ensure!(
            chrono::DateTime::parse_from_rfc3339(&list.measured_at)
                .is_ok_and(|at| at <= chrono::Utc::now()),
            "{} does not say when it was measured",
            path.display()
        );
        Ok(list)
    }

    /// The list a bundle was exported with, from what it says of itself.
    fn of(bundle: &Value) -> Option<Self> {
        let items: Vec<&Value> = bundle["absent"]
            .as_array()?
            .iter()
            .filter(|a| a["missing_since_before"].is_string())
            .collect();
        Some(Self {
            measured_at: items.first()?["missing_since_before"].as_str()?.into(),
            items: items
                .iter()
                .filter_map(|a| serde_json::from_value((*a).clone()).ok())
                .collect(),
        })
    }
}

type Files = (BTreeMap<String, Value>, Vec<Value>, Vec<Value>, Vec<Value>);

enum FileRead {
    Carried,
    Missing,
    Failed(String),
}

/// Where a clip with this digest is in the voice folder: found, absent from
/// a folder that was read completely, or inconclusive when the folder or one
/// of its files could not be read (a clip there could not be ruled out).
#[derive(Debug, Clone, PartialEq, Eq)]
enum DigestSearch {
    Found(PathBuf),
    Absent,
    Inconclusive(String),
}

#[derive(Default)]
struct DigestIndex {
    found: BTreeMap<String, PathBuf>,
    errors: Vec<String>,
}

fn index_folder(dir: &Path) -> DigestIndex {
    let mut index = DigestIndex::default();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return index,
        Err(error) => {
            index.errors.push(format!("{}: {error}", dir.display()));
            return index;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                index.errors.push(format!("{}: {error}", dir.display()));
                continue;
            }
        };
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_file() => match std::fs::read(&path) {
                Ok(bytes) => {
                    index
                        .found
                        .insert(format!("{:x}", Sha256::digest(&bytes)), path);
                }
                Err(error) => index.errors.push(format!("{}: {error}", path.display())),
            },
            Ok(_) => {}
            Err(error) => index.errors.push(format!("{}: {error}", path.display())),
        }
    }
    index
}

/// Search the voice folder by digest, indexing it once per folder and process.
fn voice_by_digest(dir: &Path, digest: &str) -> DigestSearch {
    use std::sync::{Mutex, OnceLock};
    static INDEX: OnceLock<Mutex<BTreeMap<PathBuf, DigestIndex>>> = OnceLock::new();
    let Ok(mut index) = INDEX.get_or_init(|| Mutex::new(BTreeMap::new())).lock() else {
        return DigestSearch::Inconclusive("voice digest index unavailable".into());
    };
    let entry = index
        .entry(dir.to_path_buf())
        .or_insert_with(|| index_folder(dir));
    match entry.found.get(digest) {
        Some(path) => DigestSearch::Found(path.clone()),
        None if entry.errors.is_empty() => DigestSearch::Absent,
        None => DigestSearch::Inconclusive(format!(
            "{} entries of the voice folder could not be read: {}",
            entry.errors.len(),
            entry.errors[0]
        )),
    }
}

/// Files the conversation's records refer to, read from the store's sidecar
/// directories. Returns (carried files, contractual losses, absences, read
/// failures). A read that fails for another reason than a missing file makes
/// the verification inconclusive; it is never counted as an absence.
fn read_files(
    files_root: &Path,
    tables: &Map<String, Value>,
    with_bytes: bool,
    media: Media,
) -> Result<Files> {
    let archive = media.archive;
    let mut refs = BTreeSet::new();
    for table in tables.values() {
        for row in table["rows"].as_array().into_iter().flatten() {
            file_references(row, &mut refs);
        }
    }
    let mut files = BTreeMap::new();
    let mut losses = Vec::new();
    let mut absent = Vec::new();
    let mut inconclusive = Vec::new();
    let mut carry = |key: String,
                     path: PathBuf,
                     expected: &str,
                     losses: &mut Vec<Value>|
     -> FileRead {
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return FileRead::Missing,
            Err(error) => return FileRead::Failed(error.to_string()),
        };
        let sha = format!("{:x}", Sha256::digest(&bytes));
        if expected != sha {
            losses.push(json!({"item": "file", "ref": key, "reason": "file bytes do not match their recorded digest"}));
            return FileRead::Carried;
        }
        let mut entry = json!({"sha256": sha, "bytes": bytes.len()});
        if with_bytes {
            entry["data"] = json!(B64.encode(&bytes));
        }
        files.insert(key, entry);
        FileRead::Carried
    };
    for sha in &refs {
        match carry(
            format!("files/{sha}"),
            sidecar(files_root, "files").join(sha),
            sha,
            &mut losses,
        ) {
            FileRead::Carried => {}
            FileRead::Missing => losses.push(json!({"item": "attachment", "ref": sha, "reason": "referenced original file is missing from the store's files"})),
            FileRead::Failed(error) => inconclusive.push(json!({"item": "attachment", "ref": sha, "error": error})),
        }
    }
    for input in rows_of(tables, "conversation_inputs") {
        let doc = parsed(input.get("doc"));
        let Some(voice) = doc.get("voice").filter(|v| v.is_object()) else {
            continue;
        };
        let id = input.get("id").and_then(Value::as_str).unwrap_or_default();
        let audio = voice["audio_sha256"].as_str().unwrap_or_default();
        if id.is_empty() || id.contains('/') || id.starts_with('.') || refs.contains(audio) {
            continue;
        }
        // A clip is kept under its capture id, or (public live recordings)
        // under another name in the same folder: found by its digest.
        let named = sidecar(files_root, "voice").join(id);
        let (key, path) = if named.exists() {
            (format!("voice/{id}"), named)
        } else {
            match voice_by_digest(&sidecar(files_root, "voice"), audio) {
                DigestSearch::Found(found) => (
                    format!(
                        "voice/{}",
                        found.file_name().and_then(|n| n.to_str()).unwrap_or(id)
                    ),
                    found,
                ),
                DigestSearch::Absent => (format!("voice/{id}"), named),
                // The clip may be there under another name: not a loss, not a pass.
                DigestSearch::Inconclusive(error) => {
                    inconclusive.push(json!({"item": "voice_clip", "ref": id, "error": error}));
                    continue;
                }
            }
        };
        match carry(key, path, audio, &mut losses) {
            FileRead::Carried => {}
            FileRead::Failed(error) => {
                inconclusive.push(json!({"item": "voice_clip", "ref": id, "error": error}))
            }
            FileRead::Missing => {
                // The engine retires a clip only after its attributed transcript
                // is committed, and never one marked for preservation
                // (voice::retire_transcribed_clip). Any other missing clip is a
                // capture that still had to be kept: a contractual loss.
                let proof = voice.get("transcription").filter(|p| p.is_object());
                let attributed = proof.is_some_and(|p| {
                    p["audio_sha256"].as_str() == Some(audio)
                        && p["configured_transcriber"]
                            .as_str()
                            .is_some_and(|t| !t.is_empty())
                }) && doc
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| !t.trim().is_empty());
                let preserved = voice.get("preserve_original") == Some(&json!(true));
                // Gone for good: a loss, unless it already was before the move.
                let gone = |reason: &str, losses: &mut Vec<Value>, absent: &mut Vec<Value>| {
                    let listed = media
                        .missing
                        .filter(|m| m.items.iter().any(|c| c.id == id && c.sha256 == audio));
                    let mut item = json!({"item": "voice_clip", "ref": id, "sha256": audio, "gone": true,
                        "has_text": attributed, "reason": reason});
                    if let Some(list) = listed {
                        item["missing_since_before"] = json!(list.measured_at);
                        absent.push(item);
                    } else {
                        losses.push(item);
                    }
                };
                // A preserved clip leaves the receiver store only for the
                // configured media-retention archive, where it is kept under
                // its digest. Without that archive the verdict stays open.
                let archived = preserved.then(|| archive.map(|dir| std::fs::read(dir.join(audio))));
                if attributed && !preserved {
                    absent.push(json!({"item": "voice_clip", "ref": id, "reason": "retired after its attributed transcript was committed"}));
                } else if let Some(Some(read)) = archived {
                    match read {
                        Ok(bytes) if format!("{:x}", Sha256::digest(&bytes)) == audio => absent.push(json!({
                            "item": "voice_clip", "ref": id,
                            "reason": "archived by media retention under its digest (digest verified)"})),
                        Ok(_) => losses.push(json!({"item": "voice_clip", "ref": id, "reason": "the archived clip does not match its digest"})),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => gone(
                            "a preserved clip is missing from the store and from the media archive",
                            &mut losses,
                            &mut absent,
                        ),
                        Err(error) => inconclusive.push(json!({"item": "voice_clip", "ref": id, "error": error.to_string()})),
                    }
                } else if preserved {
                    inconclusive.push(json!({"item": "voice_clip", "ref": id,
                        "error": "a preserved clip left the store; pass --media-archive to check the media-retention archive"}));
                } else {
                    gone(
                        "a voice capture without an attributed transcript is missing its clip",
                        &mut losses,
                        &mut absent,
                    );
                }
            }
        }
    }
    let external = rows_of(tables, "interaction_artifact_blobs").len();
    if external > 0 {
        absent.push(json!({"item": "artifact_blob", "count": external, "reason": "artifact bytes live in the configured artifact store, outside the Gateway store; links and digests are carried"}));
    }
    Ok((files, losses, absent, inconclusive))
}

fn schema_digest(conn: &Connection) -> Result<String> {
    let rows = conn
        .prepare("SELECT type,name,COALESCE(sql,'') FROM sqlite_master ORDER BY type,name")?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(digest(&rows))
}

#[allow(clippy::too_many_arguments)]
fn build(
    conn: &Connection,
    tables: &BTreeMap<String, StoreTable>,
    c: &Conversation,
    files_root: &Path,
    with_bytes: bool,
    native_goals: &Value,
    media: Media,
) -> Result<Value> {
    let (carried, rebuildable) = read_rows(conn, tables, c)?;
    let (files, losses, absent, inconclusive) =
        read_files(files_root, &carried, with_bytes, media)?;
    let contract = contract_view(c, &carried, &files, native_goals);
    let mut bundle = json!({
        "format": FORMAT,
        "engine": {"name": "daimon-gateway", "version": env!("CARGO_PKG_VERSION"), "schema_sha256": schema_digest(conn)?},
        "conversation": {"session": c.session, "chat": c.chat, "thread": c.thread, "human": c.human},
        "contract": contract,
        "tables": carried,
        "rebuildable": rebuildable,
        "files": files,
        "losses": losses,
        "absent": absent,
        "inconclusive": inconclusive,
    });
    bundle["sha256"] = json!(bundle_digest(&bundle));
    Ok(bundle)
}

fn bundle_digest(bundle: &Value) -> String {
    let mut body = bundle.clone();
    if let Some(o) = body.as_object_mut() {
        o.remove("sha256");
        o.remove("exported_at");
    }
    digest(&body)
}

/// Export conversations from a store through one read-only transaction,
/// handing each bundle to 'each' as soon as it is built (one in memory at a
/// time). 'native_goals' holds the adapter's goal reads by native session.
pub(crate) fn export_each(
    store: &Path,
    files_root: &Path,
    selector: Option<Selector>,
    native_goals: &Value,
    media: Media,
    mut each: impl FnMut(Value) -> Result<()>,
) -> Result<usize> {
    let conn = open_read_only(store)?;
    conn.execute_batch("BEGIN")?;
    let tables = store_tables(&conn)?;
    let selected = conversations(&conn, selector)?;
    for c in &selected {
        let mut bundle = build(&conn, &tables, c, files_root, true, native_goals, media)?;
        bundle["exported_at"] = json!(chrono::Utc::now().to_rfc3339());
        each(bundle)?;
    }
    conn.execute_batch("ROLLBACK")?;
    Ok(selected.len())
}

/// Export conversations into memory (tests).
#[cfg(test)]
pub(crate) fn export(
    store: &Path,
    files_root: &Path,
    selector: Option<Selector>,
) -> Result<Vec<Value>> {
    let mut bundles = Vec::new();
    export_each(
        store,
        files_root,
        selector,
        &Value::Null,
        Media::default(),
        |b| {
            bundles.push(b);
            Ok(())
        },
    )?;
    Ok(bundles)
}

/// Check a bundle's own digests (tables, files, whole bundle).
fn integrity(bundle: &Value) -> Vec<String> {
    let mut failures = Vec::new();
    if bundle["format"] != FORMAT {
        failures.push(format!("format: expected {FORMAT}"));
    }
    if bundle["sha256"].as_str() != Some(bundle_digest(bundle).as_str()) {
        failures.push("bundle digest does not match its content".into());
    }
    for (name, table) in bundle["tables"].as_object().into_iter().flatten() {
        if table["sha256"].as_str()
            != Some(digest(&json!({"columns": table["columns"], "rows": table["rows"]})).as_str())
        {
            failures.push(format!("table {name}: digest does not match its rows"));
        }
    }
    for (key, file) in bundle["files"].as_object().into_iter().flatten() {
        let ok = file["data"]
            .as_str()
            .and_then(|d| B64.decode(d).ok())
            .is_some_and(|bytes| {
                format!("{:x}", Sha256::digest(&bytes))
                    == file["sha256"].as_str().unwrap_or_default()
            });
        if !ok {
            failures.push(format!("file {key}: bytes do not match their digest"));
        }
    }
    failures
}

/// Verify a bundle against a store: the bundle is intact, nothing it carries is
/// lost, changed or duplicated in the store, and the native session, surface
/// address, workspace and files are the same. Rows the store accepted after the
/// export are reported as newer (an error only with 'exact').
#[cfg(test)]
pub(crate) fn verify(
    bundle: &Value,
    store: &Path,
    files_root: &Path,
    exact: bool,
) -> Result<Value> {
    verify_with(bundle, store, files_root, exact, None, &Value::Null)
}

/// Verify, reading preserved voice clips from the media-retention archive.
pub(crate) fn verify_with(
    bundle: &Value,
    store: &Path,
    files_root: &Path,
    exact: bool,
    archive: Option<&Path>,
    destination_goals: &Value,
) -> Result<Value> {
    let known = AlreadyMissing::of(bundle);
    let mut failures = integrity(bundle);
    for loss in bundle["losses"].as_array().into_iter().flatten() {
        failures.push(format!("contractual loss recorded at export: {loss}"));
    }
    let conn = open_read_only(store)?;
    conn.execute_batch("BEGIN")?;
    let tables = store_tables(&conn)?;
    let wanted = &bundle["conversation"];
    let selector = Selector::Topic {
        chat: wanted["chat"].as_i64().context("bundle chat")?,
        thread: wanted["thread"].as_i64().context("bundle thread")?,
    };
    let target = match conversations(&conn, Some(selector)) {
        // The destination's native goals come from its own adapter read,
        // never from the bundle.
        Ok(found) => Some(build(
            &conn,
            &tables,
            &found[0],
            files_root,
            false,
            destination_goals,
            Media {
                archive,
                missing: known.as_ref(),
            },
        )?),
        Err(_) => None,
    };
    conn.execute_batch("ROLLBACK")?;
    let Some(target) = target else {
        failures.push("conversation is not in the store".into());
        return Ok(json!({"ok": false, "failures": failures}));
    };
    let (mut lost, mut changed, mut newer, mut carried) = (0, 0, 0, 0);
    for (name, table) in bundle["tables"].as_object().into_iter().flatten() {
        let columns = table["columns"].as_array().cloned().unwrap_or_default();
        let pk: Vec<usize> = table["pk"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| columns.iter().position(|c| c == p))
            .collect();
        let key = |row: &Value| -> String {
            let cells = row.as_array().cloned().unwrap_or_default();
            if pk.is_empty() {
                serde_json::to_string(&cells).unwrap_or_default()
            } else {
                serde_json::to_string(&pk.iter().map(|i| cells[*i].clone()).collect::<Vec<_>>())
                    .unwrap_or_default()
            }
        };
        let Some(there) = target["tables"].get(name) else {
            failures.push(format!("table {name}: absent from the store"));
            continue;
        };
        // Columns are matched by name: a store migrated in place may order them
        // differently from a fresh schema, or have columns added since.
        let their_columns = there["columns"].as_array().cloned().unwrap_or_default();
        let Some(positions) = columns
            .iter()
            .map(|c| their_columns.iter().position(|t| t == c))
            .collect::<Option<Vec<_>>>()
        else {
            failures.push(format!(
                "table {name}: the store lacks a column the bundle carries"
            ));
            continue;
        };
        let projected: Vec<Value> = there["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| Value::Array(positions.iter().map(|i| r[*i].clone()).collect()))
            .collect();
        let there: BTreeMap<String, &Value> = projected.iter().map(|r| (key(r), r)).collect();
        let here: BTreeMap<String, &Value> = table["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| (key(r), r))
            .collect();
        for (k, row) in &here {
            carried += 1;
            match there.get(k) {
                None => {
                    lost += 1;
                    failures.push(format!("table {name}: row {k} lost"));
                }
                Some(other) if other != row => {
                    changed += 1;
                    failures.push(format!("table {name}: row {k} changed"));
                }
                _ => {}
            }
        }
        let extra = there.keys().filter(|k| !here.contains_key(*k)).count();
        newer += extra;
        if exact && extra > 0 {
            failures.push(format!("table {name}: {extra} rows not in the bundle"));
        }
    }
    let (here, there) = (&bundle["contract"], &target["contract"]);
    if here["surface"] != there["surface"] {
        failures.push("surface address differs from the bundle".into());
    }
    if here["native"]["effective"] != there["native"]["effective"] {
        failures.push("effective native session differs from the bundle".into());
    }
    if here["native"]["continuity_seeds"] != there["native"]["continuity_seeds"] {
        failures.push("continuity seeds differ from the bundle".into());
    }
    // Goals: Gateway-run goals are compared; a native goal's reference
    // (harness and native session) is compared with the source, and its state
    // is compared when both sides read it; an unread state stays unknown.
    let goal_refs = |side: &Value| -> Vec<Value> {
        side["goals"].as_array().into_iter().flatten().map(|g| {
            if g["kind"] == "native" {
                json!({"kind": "native", "harness": g["harness"], "native_session": g["native_session"]})
            } else {
                g.clone()
            }
        }).collect()
    };
    if goal_refs(here) != goal_refs(there) {
        failures.push("goals differ from the bundle".into());
    }
    // A native goal is verified only when both the origin and the destination
    // were read through their adapters and every observed field agrees:
    // status, pause, objective, budget and accounting.
    let (mut verified, mut unverified, mut mismatched) = (Vec::new(), Vec::new(), Vec::new());
    for goal in here["goals"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|g| g["kind"] == "native")
    {
        let reference =
            json!({"harness": goal["harness"], "native_session": goal["native_session"]});
        let other = there["goals"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|g| g["kind"] == "native" && g["native_session"] == goal["native_session"]);
        match other {
            Some(other) if goal["state"] == "observed" && other["state"] == "observed" => {
                // Authorship is the store's goal attribution evidence, compared too.
                let fields = ["status", "paused", "objective_sha256", "token_budget", "tokens_used", "time_used_seconds", "store_evidence"];
                let differing: Vec<&str> = fields.into_iter().filter(|f| goal[*f] != other[*f]).collect();
                if differing.is_empty() {
                    verified.push(reference);
                } else {
                    mismatched.push(json!({"goal": reference, "fields": differing}));
                }
            }
            _ => unverified.push(json!({"goal": reference,
                "origin": goal["state"], "destination": other.map_or(json!("absent"), |o| o["state"].clone())})),
        }
    }
    if here["workspace"]["path"] != there["workspace"]["path"] {
        failures.push("workspace path differs from the bundle".into());
    } else if here["workspace"]["exists"] == json!(true)
        && there["workspace"]["exists"] != json!(true)
    {
        failures.push("workspace folder no longer exists".into());
    } else if here["workspace"]["head"] != there["workspace"]["head"]
        || here["workspace"]["checkouts"] != there["workspace"]["checkouts"]
    {
        // Same folder name, different revision: C11/C12 are not the same.
        failures.push("workspace revision differs from the bundle".into());
    }
    let refs: BTreeSet<&str> = there["originals"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| o["ref"].as_str())
        .collect();
    for original in here["originals"].as_array().into_iter().flatten() {
        if !refs.contains(original["ref"].as_str().unwrap_or_default()) {
            failures.push(format!("original {} lost", original["ref"]));
        }
    }
    if there["duplicated_telegram_messages"]
        .as_array()
        .is_some_and(|d| !d.is_empty())
    {
        failures.push(format!(
            "duplicated originals: {}",
            there["duplicated_telegram_messages"]
        ));
    }
    for (key, file) in bundle["files"].as_object().into_iter().flatten() {
        if target["files"].get(key).map(|f| &f["sha256"]) != Some(&file["sha256"]) {
            failures.push(format!("file {key}: missing or changed in the store"));
        }
    }
    for loss in target["losses"].as_array().into_iter().flatten() {
        failures.push(format!("contractual loss in the store: {loss}"));
    }
    // A read that failed is neither a loss nor a pass: the verdict is open.
    let inconclusive: Vec<Value> = bundle["inconclusive"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(target["inconclusive"].as_array().into_iter().flatten())
        .cloned()
        .collect();
    if !inconclusive.is_empty() {
        failures.push(format!("inconclusive: {} reads failed", inconclusive.len()));
    }
    let store_exact = failures.is_empty();
    Ok(json!({
        // Continuity verified: the store restored exactly AND every native
        // goal read and equal on both sides. 'store_restored_exactly' alone
        // says nothing about native goals that were not read.
        "ok": store_exact && unverified.is_empty() && mismatched.is_empty(),
        "store_restored_exactly": store_exact,
        "native_goals": {"verified": verified, "unverified": unverified, "mismatched": mismatched},
        "inconclusive": !inconclusive.is_empty(),
        "unknown": unverified.len(),
        "rows_carried": carried, "rows_lost": lost, "rows_changed": changed, "rows_newer": newer,
        "originals": here["originals"].as_array().map_or(0, Vec::len),
        "files": bundle["files"].as_object().map_or(0, Map::len),
        "rebuildable_not_carried": bundle["rebuildable"].as_object().map_or(0, Map::len),
        "absent": bundle["absent"].as_array().map_or(0, Vec::len),
        "failures": failures,
    }))
}

/// Restore a bundle into an empty directory as 'state.sqlite' (with its files),
/// creating the schema with this engine, then inserting the carried rows
/// exactly. Triggers are suspended during the insert and recreated after, so
/// no row is rewritten; rebuildable projections are left empty.
pub(crate) fn restore(bundle: &Value, into: &Path) -> Result<PathBuf> {
    let failures = integrity(bundle);
    ensure!(failures.is_empty(), "Bundle is not intact: {failures:?}");
    std::fs::create_dir_all(into)?;
    ensure!(
        std::fs::read_dir(into)?.next().is_none(),
        "Restore needs an empty directory"
    );
    let db = into.join("state.sqlite");
    let defaults = crate::store::SessionDefaults {
        cwd: into.to_path_buf(),
        model: None,
        reasoning_effort: None,
        session_prompt: None,
        sandbox_mode: "read-only".into(),
        approval_policy: "never".into(),
        search_mode: crate::config::SearchMode::Disabled,
        add_dirs: Vec::new(),
    };
    drop(crate::store::Store::open_with_external_bot(
        &db,
        &[],
        &defaults,
        None,
        false,
    )?);
    let mut conn = Connection::open(&db)?;
    merge(&mut conn, bundle, false, None, None, None)?;
    write_files(bundle, &db)?;
    Ok(db)
}

/// Writes every carried row of a bundle into a store in one transaction
/// (rows with the same key are replaced). Triggers are suspended inside the
/// transaction and restored before it commits.
/// Rows shared with every conversation of the person (the paired human's
/// role and permission). An import into a live store (R3) references the
/// store's row and keeps its current values: a change made while the
/// conversation was away is never reverted.
/// A session request is the requester's: its disposition (returned, with
/// its return) is never reverted by another conversation's import (review
/// r8); the requester's own outcomes are applied below.
const SHARED_ON_LIVE_IMPORT: &[&str] = &["users", "interaction_session_requests"];

// Test fault points of an R3 import (crosscheck 6): the named write fails.
#[cfg(test)]
thread_local! {
    pub(crate) static R3_FAULT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
}

fn r3_fault(point: &str) -> Result<()> {
    #[cfg(test)]
    ensure!(
        R3_FAULT.with(std::cell::Cell::get) != point,
        "{point} failed (injected)"
    );
    let _ = point;
    Ok(())
}

fn merge(
    conn: &mut Connection,
    bundle: &Value,
    live: bool,
    config: Option<&crate::config::Config>,
    mut ledger: Option<&mut daimon_engine_flag::FlagStore>,
    handover: Option<&str>,
) -> Result<Value> {
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    // A table this engine creates on first use (core M4) may be carried
    // before the store ever used it.
    conn.execute_batch(crate::store::ENGINE_FLAG_RETURNS)?;
    conn.execute_batch(crate::store::ENGINE_FLAG_RETURN_REFUSALS)?;
    conn.execute_batch(crate::store::ENGINE_FLAG_RETURN_TURNS)?;
    conn.execute_batch(crate::store::ENGINE_FLAG_HISTORY)?;
    conn.execute_batch(RETURN_META)?;
    conn.execute_batch(IMPORT_IDS)?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    // Into a live store (R3): rows the other engine added get this store's
    // ids, stable across retries of the same bundle, and no carried row may
    // replace a row of another conversation.
    let mut bundle = if live {
        let bundle = assign_ids(&tx, bundle)?;
        ensure_owned(&tx, &bundle)?;
        bundle
    } else {
        bundle.clone()
    };
    let mut intended = Vec::new();
    let triggers = tx
        .prepare("SELECT name,sql FROM sqlite_master WHERE type='trigger' AND sql IS NOT NULL")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (name, _) in &triggers {
        tx.execute_batch(&format!("DROP TRIGGER \"{name}\""))?;
    }
    let engine = store_tables(&tx)?;
    for (name, table) in bundle["tables"].as_object().into_iter().flatten() {
        let columns: Vec<String> = table["columns"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c.as_str().map(str::to_owned))
            .collect();
        let have = engine
            .get(name)
            .with_context(|| format!("This engine has no table {name}"))?;
        for column in &columns {
            ensure!(
                have.columns.contains(column),
                "This engine's {name} has no column {column}"
            );
        }
        let verb = if live && SHARED_ON_LIVE_IMPORT.contains(&name.as_str()) {
            "INSERT OR IGNORE"
        } else {
            "INSERT OR REPLACE"
        };
        let sql = format!(
            "{verb} INTO \"{name}\"({}) VALUES({})",
            columns
                .iter()
                .map(|c| format!("\"{c}\""))
                .collect::<Vec<_>>()
                .join(","),
            (1..=columns.len())
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(",")
        );
        let mut statement = tx.prepare(&sql)?;
        for row in table["rows"].as_array().into_iter().flatten() {
            let values = row
                .as_array()
                .context("row")?
                .iter()
                .map(sql_of)
                .collect::<Result<Vec<_>>>()?;
            statement.execute(rusqlite::params_from_iter(values))?;
        }
    }
    // Core M4 (R3, review r9): each cross-session event this conversation
    // received on the other engine, applied with this engine's own receiver
    // (`cross_return_on`) under the same event id: a return this store
    // already has is found, not doubled; a new one is admitted as this
    // requester's own instruction and its request linked to it in this
    // transaction. Its execution phase there is its outcome here (below).
    if live {
        // As the live receiver does (review r10): the per-session route of the
        // profile, and the ledger's withdrawals reconciled with this store's
        // requests (either side's stop wins over a later result).
        let profile = config
            .and_then(|c| c.interaction.as_ref())
            .map(|c| crate::store::interaction_profile_on(&tx, c))
            .transpose()?;
        if let Some(ledger) = ledger.as_deref_mut() {
            let open = ledger.obligations_in("open")?;
            let mut withdrawn: Vec<String> = ledger
                .obligations_in("withdrawn")?
                .into_iter()
                .map(|o| o.id)
                .collect();
            let ids: Vec<String> = open.iter().map(|o| o.id.clone()).collect();
            // Crosscheck 6: a withdrawal this store decides is first an
            // intent in the ledger (its events wait while it is open); this
            // store's side is in this transaction, the ledger's after it
            // commits. A failure after the intent leaves it open: a retried
            // import completes it, and so does the old engine's own
            // reconciliation (`reconcile_withdrawals`), from this store's
            // withdrawn row.
            let tag = handover
                .or_else(|| bundle["sha256"].as_str())
                .unwrap_or_default()
                .to_string();
            for id in crate::store::reconcile_requests_on(&tx, &ids, &withdrawn)? {
                let requester = &open
                    .iter()
                    .find(|o| o.id == id)
                    .context("obligation")?
                    .requester;
                r3_fault("r3-intent")?;
                let intent = daimon_engine_flag::WithdrawalIntent {
                    id: format!("r3:{tag}:{id}"),
                    requester: requester.clone(),
                    obligation: Some(id.clone()),
                    epoch: crate::engine_flag::now(),
                    handover: handover.map(str::to_string),
                };
                ledger.intend_withdrawal(&intent, crate::engine_flag::now())?;
                tx.execute(
                    "UPDATE interaction_session_requests SET phase='withdrawn' WHERE id=?1 AND phase='requested'",
                    [&id],
                )?;
                intended.push(intent.id);
                withdrawn.push(id);
            }
        }
        let mut resolved = Vec::new();
        for c in bundle["cross_returns"]
            .as_array()
            .cloned()
            .unwrap_or_default()
        {
            let event = c["event"].as_str().unwrap_or_default();
            let executor = c["executor"].as_str().unwrap_or_default();
            let executor = executor.rsplit(' ').next().and_then(|k| k.split_once(':'));
            let executor = crate::models::SessionKey::new(
                executor.and_then(|(c, _)| c.parse().ok()).unwrap_or(0),
                executor.and_then(|(_, t)| t.parse().ok()),
            );
            let request = c["request"].as_str().unwrap_or_default();
            let applied = crate::store::cross_return_on(
                &tx,
                "core-m4-bridge",
                profile.as_ref(),
                request,
                event,
                c["completed"].as_bool().unwrap_or(false),
                "",
                c["text"].as_str().unwrap_or_default(),
                executor,
                // A return the new core holds was admitted by the ledger
                // (cross-check item 5): created here too; a withdrawal since
                // holds its execution, as on the new core.
                Some(true),
            )?;
            let mut r = c.clone();
            match applied {
                crate::store::CrossReturn::Applied(i, _) => {
                    r["instruction"] = json!(i.id);
                    bundle["instruction_outcomes"] = json!(
                        [
                            bundle["instruction_outcomes"]
                                .as_array()
                                .cloned()
                                .unwrap_or_default(),
                            vec![json!({"id": i.id, "phase": c["phase"], "turn": c["turn"]})]
                        ]
                        .concat()
                    );
                }
                crate::store::CrossReturn::Suppressed(reason) => r["suppressed"] = json!(reason),
                crate::store::CrossReturn::Unknown => {
                    anyhow::bail!(
                        "Cross-session event {event} for a request this store does not have"
                    )
                }
            }
            resolved.push(r);
        }
        bundle["cross_returns"] = json!(resolved);
    }
    let bundle = &bundle;
    // Core M4 (R3): the outcome of each instruction the other engine took,
    // by its stable id, reconciled with the live row (one created after the
    // earlier export included) in the transaction that writes its history.
    // A row already past waiting keeps its own outcome.
    if live {
        for o in bundle["instruction_outcomes"]
            .as_array()
            .into_iter()
            .flatten()
        {
            tx.execute(
                "UPDATE interaction_instructions SET phase=?2, doc=json_set(doc,'$.phase',?2)
                 WHERE id=?1 AND phase IN ('queued','retained','retained_unsent','pending','received','submitting','steering')",
                rusqlite::params![o["id"].as_str().unwrap_or_default(), o["phase"].as_str().unwrap_or_default()],
            )?;
            // Bound to the history turn of its answer (this store's id for
            // it), so its authorship names that turn's author: also an
            // answer that left it open (uncertain, crosscheck 7e), once the
            // instruction is this store's and its author the one the other
            // engine answered for; a mismatch stops the import.
            if let Some(turn) = o["turn"].as_str() {
                let id = o["id"].as_str().unwrap_or_default();
                let requester = instruction_requester(&tx, id)?;
                let author = o["author"].as_str();
                let same = o.get("author").is_none()
                    || match (author, requester.as_deref()) {
                        (None, None) => true,
                        (Some(a), Some(r)) => {
                            a.ends_with(&format!("from {r}")) || a.contains(&format!("({r})"))
                        }
                        _ => false,
                    };
                ensure!(
                    same,
                    "The history turn {turn} answers instruction {id} for {author:?}, but this store's instruction is {requester:?}'s"
                );
                tx.execute(
                    "UPDATE interaction_instructions SET doc=json_set(doc,'$.local_turn',
                        (SELECT local_id FROM continuity_import_ids WHERE source=?2))
                     WHERE id=?1 AND phase IN ('accepted','uncertain') AND json_extract(doc,'$.local_turn') IS NULL
                       AND EXISTS(SELECT 1 FROM continuity_import_ids WHERE source=?2)",
                    rusqlite::params![id, turn],
                )?;
            }
        }
    }
    for (_, sql) in &triggers {
        tx.execute_batch(sql)?;
    }
    r3_fault("r3-commit")?;
    tx.commit()?;
    // The ledger's side of each intent, once this store's side is durable.
    if let Some(ledger) = ledger {
        for id in &intended {
            if let Err(error) = r3_fault("r3-withdraw")
                .and_then(|()| Ok(ledger.withdraw_intended(id, crate::engine_flag::now())?))
            {
                tracing::warn!(id, "R3 withdrawal kept as an open intent: {error:#}");
            }
        }
    }
    Ok(bundle.clone())
}

use rusqlite::OptionalExtension as _;

/// What the new core knew of a module's return R3 handed back as a retained
/// return (crosscheck 7c): its id, producer, exact phase, obligation and
/// receipts, kept beside the row (as it was `written`) so the next R2
/// restores them while the old engine has not moved the row on.
pub(crate) const RETURN_META: &str = "CREATE TABLE IF NOT EXISTS engine_flag_return_meta(
    dedup TEXT PRIMARY KEY, chat_id INTEGER NOT NULL, thread_id INTEGER NOT NULL, id TEXT NOT NULL,
    producer TEXT NOT NULL, phase TEXT NOT NULL, obligation TEXT NOT NULL, receipts TEXT NOT NULL,
    written TEXT NOT NULL)";

/// Ids this store gave to rows another engine added (core M4, R3): the same
/// source always maps to the same local id, so importing a bundle twice
/// changes nothing.
pub(crate) const IMPORT_IDS: &str = "CREATE TABLE IF NOT EXISTS continuity_import_ids(
    source TEXT PRIMARY KEY, table_name TEXT NOT NULL, local_id INTEGER NOT NULL)";

/// The conversation (`CHAT:THREAD`) that asked for an instruction of this
/// store, as it recorded it: the session request it executes, else its
/// input's session author; `None` for a human's instruction. An error when
/// the instruction is not in this store.
fn instruction_requester(tx: &Connection, id: &str) -> Result<Option<String>> {
    let input: Option<String> = tx
        .query_row(
            "SELECT input_id FROM interaction_instructions WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    let input = input.with_context(|| format!("Instruction {id} is not in this store"))?;
    let request: Option<(i64, i64)> = tx
        .query_row(
            "SELECT caller_chat, caller_topic FROM interaction_session_requests WHERE target_instruction=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((chat, topic)) = request {
        return Ok(Some(format!("{chat}:{topic}")));
    }
    let author: Option<String> = tx
        .query_row(
            "SELECT doc FROM interaction_session_authors WHERE input_id=?1",
            [input],
            |r| r.get(0),
        )
        .optional()?;
    Ok(author.map(|d| {
        let s = &parsed(Some(&Value::String(d)))["session"];
        format!("{}:{}", s["chat_id"], s["thread_id"])
    }))
}

/// Replaces each `core:...` turn id of the bundle with this store's id.
fn assign_ids(tx: &rusqlite::Transaction<'_>, bundle: &Value) -> Result<Value> {
    let mut out = bundle.clone();
    let Some(table) = out["tables"].get_mut("turns") else {
        return Ok(out);
    };
    let Some(id_column) = table["columns"]
        .as_array()
        .and_then(|c| c.iter().position(|c| c == "id"))
    else {
        return Ok(out);
    };
    let mut next: i64 = tx.query_row(
        "SELECT MAX(COALESCE((SELECT MAX(id) FROM turns),0), COALESCE((SELECT MAX(local_id) FROM continuity_import_ids WHERE table_name='turns'),0))",
        [],
        |r| r.get(0),
    )?;
    for row in table["rows"].as_array_mut().into_iter().flatten() {
        let Some(source) = row[id_column]
            .as_str()
            .filter(|s| s.starts_with("core:"))
            .map(str::to_owned)
        else {
            continue;
        };
        let known: Option<i64> = tx
            .query_row(
                "SELECT local_id FROM continuity_import_ids WHERE source=?1",
                [&source],
                |r| r.get(0),
            )
            .optional()?;
        let id = if let Some(id) = known {
            id
        } else {
            next += 1;
            tx.execute(
                "INSERT INTO continuity_import_ids(source,table_name,local_id) VALUES(?1,'turns',?2)",
                rusqlite::params![source, next],
            )?;
            next
        };
        row[id_column] = json!(id);
    }
    Ok(out)
}

/// Refuses a bundle whose rows would replace a row that belongs to another
/// conversation of this store.
fn ensure_owned(tx: &rusqlite::Transaction<'_>, bundle: &Value) -> Result<()> {
    let session = bundle["conversation"]["session"].as_i64().unwrap_or(-1);
    let chat = bundle["conversation"]["chat"].as_i64().unwrap_or(0);
    let thread = bundle["conversation"]["thread"].as_i64().unwrap_or(0);
    let engine = store_tables(tx)?;
    for (name, table) in bundle["tables"].as_object().into_iter().flatten() {
        let Some(have) = engine.get(name) else {
            continue;
        };
        if have.pk.is_empty() || name == "users" {
            continue;
        }
        let columns: Vec<String> = table["columns"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c.as_str().map(str::to_owned))
            .collect();
        let owner: Vec<&str> = ["session_id", "chat_id", "thread_id"]
            .into_iter()
            .filter(|c| have.columns.iter().any(|h| h == c))
            .collect();
        let payload = name == "incoming_updates";
        let parts = name == "topic_publication_parts";
        if owner.is_empty() && !payload && !parts && name != "sessions" {
            continue;
        }
        let select = if payload {
            "json_extract(payload_json,'$.message.chat.id'),json_extract(payload_json,'$.message.message_thread_id')".to_string()
        } else if parts {
            "(SELECT session_id FROM topic_publications p WHERE p.id=publication)".to_string()
        } else if name == "sessions" {
            "chat_id,thread_id".to_string()
        } else {
            owner
                .iter()
                .map(|c| format!("\"{c}\""))
                .collect::<Vec<_>>()
                .join(",")
        };
        let condition = have
            .pk
            .iter()
            .enumerate()
            .map(|(i, c)| format!("\"{c}\"=?{}", i + 1))
            .collect::<Vec<_>>()
            .join(" AND ");
        let sql = format!("SELECT {select} FROM \"{name}\" WHERE {condition}");
        for row in table["rows"].as_array().into_iter().flatten() {
            let Some(cells) = row.as_array() else {
                continue;
            };
            let key: Vec<rusqlite::types::Value> = have
                .pk
                .iter()
                .map(|p| {
                    columns
                        .iter()
                        .position(|c| c == p)
                        .map_or(Ok(rusqlite::types::Value::Null), |i| sql_of(&cells[i]))
                })
                .collect::<Result<_>>()?;
            let found: Option<Vec<Value>> = tx
                .query_row(&sql, rusqlite::params_from_iter(key), |r| {
                    (0..r.as_ref().column_count())
                        .map(|i| r.get_ref(i).map(value_of))
                        .collect()
                })
                .optional()?;
            let Some(found) = found else { continue };
            let expected: Vec<Value> = if payload || name == "sessions" {
                vec![json!(chat), json!(thread)]
            } else if parts {
                vec![json!(session)]
            } else {
                owner
                    .iter()
                    .map(|c| match *c {
                        "session_id" => json!(session),
                        "chat_id" => json!(chat),
                        _ => json!(thread),
                    })
                    .collect()
            };
            let same = found
                .iter()
                .zip(&expected)
                .all(|(f, e)| f.is_null() || f == e);
            ensure!(
                same,
                "{name}: a carried row would replace a row of another conversation ({found:?} is not {expected:?})"
            );
        }
    }
    Ok(())
}

fn write_files(bundle: &Value, db: &Path) -> Result<()> {
    for (key, file) in bundle["files"].as_object().into_iter().flatten() {
        let (kind, name) = key.split_once('/').context("file key")?;
        ensure!(
            matches!(kind, "files" | "voice") && !name.contains('/') && !name.starts_with('.'),
            "Unexpected file key {key}"
        );
        let dir = sidecar(db, kind);
        private_dir(&dir)?;
        let bytes = B64.decode(file["data"].as_str().context("file data")?)?;
        let path = dir.join(name);
        // Files are content-addressed: one already there with the same
        // bytes is the same file (a retried import), different bytes stop it.
        if let Ok(existing) = std::fs::read(&path) {
            ensure!(
                Sha256::digest(&existing) == Sha256::digest(&bytes),
                "{key} exists with other bytes"
            );
            continue;
        }
        private_file(&path, &bytes)?;
    }
    Ok(())
}

/// Imports a bundle into a live store (core M4, R3): the conversation's rows
/// it carries are written (replacing rows with the same key) and then read
/// back; the import is exact when every carried row is in the store as
/// carried. The bundle comes from this engine's export at the earlier move,
/// completed by the bridge with what the other engine accepted after it.
#[cfg(test)]
pub(crate) fn import(bundle: &Value, store: &Path) -> Result<Value> {
    import_with(bundle, store, None, None)
}

/// The history block of an R3 import (C3): the turns the other engine
/// served, as the import added them (`core:` sources), for the topic's
/// session, keyed by the handover (`--handover`, else the bundle digest).
/// A Claude topic gets it as a continuity seed (the worker's continuity
/// context, consumed when a turn that carried it completes); any other
/// harness as a pending `engine_flag_history` row, given as the next turn's
/// context and consumed the same way. Idempotent by its key.
fn stage_history(
    conn: &mut Connection,
    bundle: &Value,
    handover: Option<&str>,
    config: Option<&crate::config::Config>,
) -> Result<Value> {
    let sources: Vec<String> = bundle["tables"]["turns"]["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            r.as_array()?
                .iter()
                .find_map(|v| v.as_str().filter(|s| s.starts_with("core:")))
        })
        .map(str::to_owned)
        .collect();
    if sources.is_empty() {
        return Ok(Value::Null);
    }
    let (chat, thread) = (
        bundle["conversation"]["chat"].as_i64().unwrap_or(0),
        bundle["conversation"]["thread"].as_i64().unwrap_or(0),
    );
    let human = bundle["conversation"]["human"].as_i64().unwrap_or(0);
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let session: i64 = tx.query_row(
        "SELECT id FROM sessions WHERE chat_id=?1 AND thread_id=?2",
        rusqlite::params![chat, thread],
        |r| r.get(0),
    )?;
    let mut turns = Vec::new();
    for source in &sources {
        let row: Option<(i64, String, Option<String>)> = tx
            .query_row(
                "SELECT t.id, t.prompt, t.assistant_text FROM turns t JOIN continuity_import_ids i
                   ON i.local_id=t.id AND i.table_name='turns' WHERE i.source=?1 AND t.session_id=?2",
                rusqlite::params![source, session],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        turns.extend(row);
    }
    turns.sort_by_key(|t| t.0);
    let mut parts: Vec<String> = turns
        .iter()
        .map(|(_, input, answer)| {
            format!(
                "Input: {input}\nAnswer: {}",
                answer.as_deref().unwrap_or("(none)")
            )
        })
        .collect();
    let budget = crate::store::CONTINUITY_SEED_MAX - 512;
    while parts.len() > 1 && parts.iter().map(String::len).sum::<usize>() > budget {
        parts.remove(0);
    }
    let text = format!(
        "{} (attributed context from this conversation's own record, not new requests)]\n{}\n[End of that history]",
        crate::store::ENGINE_HISTORY_HEADER,
        parts.join("\n\n")
    );
    let key = handover.map_or_else(
        || bundle["sha256"].as_str().unwrap_or_default().to_string(),
        str::to_owned,
    );
    let ids: Vec<i64> = turns.iter().map(|t| t.0).collect();
    // The harness the live profile routes the topic to; else the session's.
    let target = config
        .and_then(|c| c.interaction.as_ref())
        .and_then(|i| i.targets.iter().find(|t| t.topic_id == thread))
        .and_then(|t| t.harness)
        .map(|h| h.name().to_string());
    let harness: Option<String> = target.or(tx
        .query_row(
            "SELECT COALESCE(s.selection_harness, (SELECT t.execution_harness FROM turns t WHERE t.session_id=s.id
               AND t.id NOT IN (SELECT local_id FROM continuity_import_ids WHERE table_name='turns')
               ORDER BY t.id DESC LIMIT 1)) FROM sessions s WHERE s.id=?1",
            [session],
            |r| r.get(0),
        )
        .optional()?
        .flatten());
    let now = crate::store::now_string();
    let sha = format!("{:x}", Sha256::digest(text.as_bytes()));
    let turns_json = json!(ids).to_string();
    tx.execute_batch(crate::store::ENGINE_FLAG_HISTORY)?;
    // This handover's link to what its history resolved to (M5 review r4): a
    // seed or history row of its own, or the same content an earlier
    // handover prepared. Read back by that id before success is reported.
    let link = |tx: &rusqlite::Transaction<'_>, state: &str, target: &str| -> Result<()> {
        tx.execute(
            "INSERT INTO engine_flag_history(handover,session_id,chat_id,thread_id,text,turns,state,seed,updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(handover,session_id) DO UPDATE SET state=excluded.state, seed=excluded.seed,
               updated_at=excluded.updated_at WHERE engine_flag_history.state='blocked'",
            rusqlite::params![key, session, chat, thread, text, turns_json, state, target, now],
        )?;
        let (s, t): (String, Option<String>) = tx.query_row(
            "SELECT state, seed FROM engine_flag_history WHERE handover=?1 AND session_id=?2",
            rusqlite::params![key, session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        ensure!(
            s == state && t.as_deref() == Some(target),
            "Handover {key} is linked to other history ({s} {t:?})"
        );
        Ok(())
    };
    let route = if harness.as_deref() == Some("claude") {
        let migration = uuid::Uuid::new_v5(
            &uuid::Uuid::NAMESPACE_URL,
            format!("engine-flag-history:{key}:{session}").as_bytes(),
        )
        .to_string();
        crate::store::validate_seed(&text, &sha)?;
        let origin = crate::store::ENGINE_HISTORY_ORIGIN;
        type SeedRow = (i64, String, String, String, Option<i64>);
        let seed_of = |id: &str| -> Result<Option<SeedRow>> {
            Ok(tx
                .query_row(
                    "SELECT session_id, sha256, origin, state, consumed_turn FROM claude_continuity_seeds
                      WHERE migration_id=?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()?)
        };
        // The seed this history resolves to: this handover's own (its id, or
        // the one its link names), else the same content an earlier handover
        // staged (linked to this one), else a new one.
        let linked: Option<String> = tx
            .query_row(
                "SELECT seed FROM engine_flag_history WHERE handover=?1 AND session_id=?2 AND state='seed'",
                rusqlite::params![key, session],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let same: Option<String> = tx
            .query_row(
                "SELECT migration_id FROM claude_continuity_seeds WHERE session_id=?1 AND sha256=?2 AND origin=?3
                  ORDER BY created_at DESC LIMIT 1",
                rusqlite::params![session, sha, origin],
                |r| r.get(0),
            )
            .optional()?;
        let id = match linked {
            Some(id) => id,
            None if seed_of(&migration)?.is_some() => migration.clone(),
            None => match same {
                Some(id) => id,
                None => {
                    let pending: Option<String> = tx
                        .query_row(
                            "SELECT migration_id FROM claude_continuity_seeds
                              WHERE chat_id=?1 AND thread_id=?2 AND state='pending'",
                            rusqlite::params![chat, thread],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if let Some(other) = pending {
                        // Both kept: the pending seed as it is, this history as
                        // a blocked row; the import fails, so the owner does
                        // not change.
                        tx.execute(
                            "INSERT OR IGNORE INTO engine_flag_history(handover,session_id,chat_id,thread_id,text,turns,state,updated_at)
                             VALUES(?1,?2,?3,?4,?5,?6,'blocked',?7)",
                            rusqlite::params![key, session, chat, thread, text, turns_json, now],
                        )?;
                        tx.commit()?;
                        bail!(
                            "Another continuity seed is pending for this topic ({other}); the history is kept as blocked"
                        );
                    }
                    tx.execute(
                        "INSERT INTO claude_continuity_seeds(migration_id,chat_id,thread_id,human,session_id,sha256,text,
                           state,created_at,updated_at,origin) VALUES(?1,?2,?3,?4,?5,?6,?7,'pending',?8,?8,?9)",
                        rusqlite::params![migration, chat, thread, human, session, sha, text, now, origin],
                    )?;
                    migration.clone()
                }
            },
        };
        // Read back by the id about to be returned.
        let Some((s, d, o, state, consumed)) = seed_of(&id)? else {
            bail!("The history seed {id} does not exist");
        };
        ensure!(
            s == session && d == sha && o == origin,
            "The history seed {id} holds other content (session {s}, origin {o})"
        );
        ensure!(
            state == "pending" || state == "consumed",
            "The history seed {id} is {state}: the handover stops"
        );
        link(&tx, "seed", &id)?;
        json!({"route": "claude_continuity_seed", "id": id, "sha256": sha, "state": state,
               "consumed_turn": consumed})
    } else {
        let row_of = |handover: &str| -> Result<Option<(String, String, String)>> {
            Ok(tx
                .query_row(
                    "SELECT text, turns, state FROM engine_flag_history WHERE handover=?1 AND session_id=?2",
                    rusqlite::params![handover, session],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?)
        };
        let own = row_of(&key)?;
        let linked: Option<String> = tx
            .query_row(
                "SELECT seed FROM engine_flag_history WHERE handover=?1 AND session_id=?2 AND state='link'",
                rusqlite::params![key, session],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let id = match (own, linked) {
            (_, Some(other)) => other,
            (Some(_), None) => key.clone(),
            (None, None) => {
                let same: Option<String> = tx
                    .query_row(
                        "SELECT handover FROM engine_flag_history WHERE session_id=?1 AND turns=?2 AND text=?3
                           AND state IN ('pending','consumed') ORDER BY updated_at DESC LIMIT 1",
                        rusqlite::params![session, turns_json, text],
                        |r| r.get(0),
                    )
                    .optional()?;
                match same {
                    Some(other) => {
                        link(&tx, "link", &other)?;
                        other
                    }
                    None => {
                        tx.execute(
                            "INSERT INTO engine_flag_history(handover,session_id,chat_id,thread_id,text,turns,state,updated_at)
                             VALUES(?1,?2,?3,?4,?5,?6,'pending',?7)",
                            rusqlite::params![key, session, chat, thread, text, turns_json, now],
                        )?;
                        key.clone()
                    }
                }
            }
        };
        // Read back by the id about to be returned.
        let Some((t, j, state)) = row_of(&id)? else {
            bail!("The history {id} does not exist");
        };
        ensure!(
            t == text && j == turns_json,
            "The history of handover {id} holds other content"
        );
        ensure!(
            state == "pending" || state == "consumed",
            "The history of handover {id} is {state}: the handover stops"
        );
        json!({"route": "engine_flag_history", "id": id, "sha256": sha, "state": state})
    };
    tx.commit()?;
    Ok(json!({"turns": ids, "pending": route}))
}

/// R3's import with the old engine's profile (`--config`): the routes and the
/// engine flag the live engine uses (review r10).
pub(crate) fn import_with(
    bundle: &Value,
    store: &Path,
    config: Option<&crate::config::Config>,
    handover: Option<&str>,
) -> Result<Value> {
    let input = bundle;
    let failures = integrity(bundle);
    ensure!(failures.is_empty(), "Bundle is not intact: {failures:?}");
    let mut conn = Connection::open(store)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    // Files first, by digest (idempotent): a failure leaves no row written.
    write_files(bundle, store)?;
    let mut ledger = config
        .and_then(|c| c.engine_flag.as_ref())
        .map(|f| daimon_engine_flag::FlagStore::open(&f.store))
        .transpose()?;
    let bundle = &merge(&mut conn, bundle, true, config, ledger.as_mut(), handover)?;
    let mut discrepancies = Vec::new();
    let mut rows = 0usize;
    for (name, table) in bundle["tables"].as_object().into_iter().flatten() {
        let columns: Vec<String> = table["columns"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c.as_str().map(str::to_owned))
            .collect();
        // A shared row is referenced, not replaced: only its key is checked.
        let shared = SHARED_ON_LIVE_IMPORT.contains(&name.as_str());
        let keys = if shared {
            let conn_tables = store_tables(&conn)?;
            conn_tables
                .get(name)
                .map(|t| t.pk.clone())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let checked: Vec<usize> = (0..columns.len())
            .filter(|i| !shared || keys.contains(&columns[*i]))
            .collect();
        let condition = checked
            .iter()
            .enumerate()
            // A null the store filled with its column's default (a NOT NULL
            // column under INSERT OR REPLACE) is not a difference.
            .map(|(n, i)| {
                format!(
                    "(?{n} IS NULL OR \"{c}\" IS ?{n})",
                    n = n + 1,
                    c = columns[*i]
                )
            })
            .collect::<Vec<_>>()
            .join(" AND ");
        let sql = format!("SELECT COUNT(*) FROM \"{name}\" WHERE {condition}");
        // An instruction with a carried outcome is checked by its outcome
        // below: the import reconciles its live row (phase, bound turn).
        let reconciled: Vec<&str> = bundle["instruction_outcomes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| o["id"].as_str())
            .collect();
        let id_column = columns.iter().position(|c| c == "id");
        for row in table["rows"].as_array().into_iter().flatten() {
            if name == "interaction_instructions"
                && id_column
                    .and_then(|i| row[i].as_str())
                    .is_some_and(|id| reconciled.contains(&id))
            {
                continue;
            }
            rows += 1;
            let all = row.as_array().context("row")?;
            let values = checked
                .iter()
                .map(|i| sql_of(&all[*i]))
                .collect::<Result<Vec<_>>>()?;
            let found: i64 =
                conn.query_row(&sql, rusqlite::params_from_iter(values), |r| r.get(0))?;
            if found != 1 {
                discrepancies.push(json!({"table": name, "row": row, "found": found}));
            }
        }
    }
    // Each cross-session event resolves to this store's return for it (the
    // same event id), with the text the other engine applied, and a
    // completed one returned its request with that instruction; a
    // suppressed one has none (review r9).
    for c in bundle["cross_returns"].as_array().into_iter().flatten() {
        let event = c["event"].as_str().unwrap_or_default();
        let found = crate::store::cross_instruction_on(&conn, event)?;
        let request: Option<(String, Option<String>)> = conn
            .query_row(
                "SELECT phase, json_extract(doc,'$.return_instruction') FROM interaction_session_requests WHERE id=?1",
                rusqlite::params![c["request"].as_str().unwrap_or_default()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let ok = match (&found, c["instruction"].as_str()) {
            (Some(i), Some(id)) => {
                i.id == id
                    && i.text.contains(c["text"].as_str().unwrap_or_default())
                    && (c["completed"] != true
                        || request
                            .as_ref()
                            .is_some_and(|(p, r)| p == "returned" && r.as_deref() == Some(id)))
            }
            (None, None) => c["suppressed"].is_string(),
            _ => false,
        };
        if !ok {
            discrepancies
                .push(json!({"cross_return": c, "found": found.map(|i| i.id), "request": request}));
        }
    }
    // Each carried instruction outcome reads back from the live row.
    for o in bundle["instruction_outcomes"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let id = o["id"].as_str().unwrap_or_default();
        let found: Option<(String, Option<i64>)> = conn
            .query_row(
                "SELECT phase, json_extract(doc,'$.local_turn') FROM interaction_instructions WHERE id=?1",
                rusqlite::params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        // An instruction answered in a history turn is bound to it (7e).
        let unbound = o["turn"].is_string() && found.as_ref().is_some_and(|f| f.1.is_none());
        if found.as_ref().map(|f| f.0.as_str()) != o["phase"].as_str() || unbound {
            discrepancies.push(json!({"instruction": id, "expected": o["phase"], "turn": o["turn"], "found": found}));
        }
    }
    // C3 on the way back (M5 reviews r1, r2): the turns this import added
    // are prepared as one pending block for the topic's session, given to its
    // next native input as context (the human original stays literal) until
    // a turn that carried it completes.
    let history = if discrepancies.is_empty() {
        // Reported; a history that cannot be prepared fails the import, so
        // the driver stops before the owner changes (M5 review r3).
        stage_history(&mut conn, input, handover, config)
            .unwrap_or_else(|e| json!({"error": format!("{e:#}")}))
    } else {
        Value::Null
    };
    let ok = discrepancies.is_empty() && history.get("error").is_none();
    Ok(
        json!({"ok": ok, "rows": rows, "discrepancies": discrepancies,
              "history": history}),
    )
}

fn private_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        match std::fs::DirBuilder::new().mode(0o700).create(dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir)?;
    Ok(())
}

fn private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("Could not write {}", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Free bytes on the filesystem holding 'path'.
fn free_bytes(path: &Path) -> Result<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let dir = if path.is_dir() {
            path.to_path_buf()
        } else {
            path.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
                .to_path_buf()
        };
        let c = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        ensure!(
            unsafe { libc::statvfs(c.as_ptr(), &mut stat) } == 0,
            "Could not read free space of {}",
            dir.display()
        );
        Ok(stat.f_bavail as u64 * stat.f_frsize as u64)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(u64::MAX)
    }
}

fn ensure_floor(path: &Path, writing: u64, floor_gb: u64) -> Result<()> {
    let floor = floor_gb.saturating_mul(1 << 30);
    let free = free_bytes(path)?;
    ensure!(
        free.saturating_sub(writing) >= floor,
        "Writing {writing} bytes at {} would leave less than the {floor_gb} GiB storage floor free ({free} bytes free)",
        path.display()
    );
    Ok(())
}

/// Write a bundle as gzip-compressed JSON, refusing to cross the storage floor.
pub(crate) fn write_bundle(bundle: &Value, path: &Path, floor_gb: u64) -> Result<u64> {
    let raw = serde_json::to_vec(bundle)?;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&raw)?;
    let compressed = encoder.finish()?;
    ensure_floor(path, compressed.len() as u64, floor_gb)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("Could not create {}", path.display()))?;
    file.write_all(&compressed)?;
    file.sync_all()?;
    Ok(compressed.len() as u64)
}

pub(crate) fn read_bundle(path: &Path) -> Result<Value> {
    let mut raw = Vec::new();
    flate2::read::GzDecoder::new(std::fs::File::open(path)?).read_to_end(&mut raw)?;
    Ok(serde_json::from_slice(&raw)?)
}

/// Copy a live store into a consistent snapshot through a read-only connection
/// ('VACUUM INTO'); the source is never written. The source path is recorded
/// beside the snapshot so files are read from the source's sidecar folders.
pub(crate) fn snapshot(store: &Path, out: &Path, floor_gb: u64) -> Result<u64> {
    ensure!(!out.exists(), "Snapshot target exists: {}", out.display());
    let size = [
        store.to_path_buf(),
        PathBuf::from(format!("{}-wal", store.display())),
    ]
    .iter()
    .filter_map(|p| std::fs::metadata(p).ok())
    .map(|m| m.len())
    .sum::<u64>();
    ensure_floor(out, size, floor_gb)?;
    let conn = Connection::open_with_flags(
        store,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    conn.execute(
        "VACUUM INTO ?1",
        [out.to_str().context("snapshot path is not UTF-8")?],
    )?;
    std::fs::write(
        PathBuf::from(format!("{}.source", out.display())),
        std::fs::canonicalize(store)?.to_string_lossy().as_bytes(),
    )?;
    Ok(std::fs::metadata(out)?.len())
}

/// The store whose sidecar folders hold this store's files.
fn files_root_of(store: &Path) -> PathBuf {
    std::fs::read_to_string(format!("{}.source", store.display()))
        .ok()
        .map(|s| PathBuf::from(s.trim()))
        .unwrap_or_else(|| store.to_path_buf())
}

/// Counts only, for receipts: no text, ids or names.
pub(crate) fn summary(bundle: &Value) -> Value {
    let c = &bundle["contract"];
    let originals = c["originals"].as_array().cloned().unwrap_or_default();
    let count = |f: &dyn Fn(&Value) -> bool| originals.iter().filter(|o| f(o)).count();
    json!({
        "tables_carried": bundle["tables"].as_object().map_or(0, Map::len),
        "rows_carried": bundle["tables"].as_object().map_or(0, |t| t.values().map(|v| v["rows"].as_array().map_or(0, Vec::len)).sum::<usize>()),
        "originals": originals.len(),
        "voice_originals": count(&|o| o["voice"].is_object() || o["kind"] == "voice"),
        "originals_with_files": count(&|o| o["files"].as_array().is_some_and(|f| !f.is_empty())),
        "turns": c["history"]["turns"], "published_answers": c["history"]["published_answers"],
        "goals": c["goals"].as_array().map_or(0, Vec::len),
        "consultations_pending": c["consultations"].as_array().map_or(0, |a| a.iter().filter(|x| x["pending"] == json!(true)).count()),
        "project_revision": c["project"]["revision"],
        "workspace_exists": c["workspace"]["exists"],
        "native_session_present": !c["native"]["effective"]["session"].is_null(),
        "native_discrepancies": c["native"]["discrepancies"].as_array().map_or(0, Vec::len),
        "native_goals_unknown": c["goals"].as_array().map_or(0, |g| g.iter().filter(|x| x["state"] == "unknown").count()),
        "inconclusive": bundle["inconclusive"].as_array().map_or(0, Vec::len),
        "files_carried": bundle["files"].as_object().map_or(0, Map::len),
        "file_bytes": bundle["files"].as_object().map_or(0, |f| f.values().filter_map(|v| v["bytes"].as_u64()).sum::<u64>()),
        "losses": bundle["losses"].as_array().map_or(0, Vec::len),
        "absent": bundle["absent"].as_array().map_or(0, Vec::len),
        "missing_since_before": bundle["absent"].as_array().map_or(0, |a| a.iter().filter(|x| x["missing_since_before"].is_string()).count()),
        "rebuildable_tables": bundle["rebuildable"].as_object().map_or(0, Map::len),
    })
}

const USAGE: &str = "Usage:
  continuity snapshot (--config CFG | --store DB) --out SNAPSHOT [--floor-gb N]
  continuity export (--config CFG | --store DB) (--topic CHAT:THREAD | --session ID | --all) --out PATH [--native-goals FILE] [--media-archive DIR] [--already-missing FILE] [--floor-gb N]
  continuity verify BUNDLE (--config CFG | --store DB) [--exact] [--media-archive DIR] [--destination-goals FILE] [--store-only]
  continuity restore BUNDLE --into EMPTY_DIR [--destination-goals FILE] [--store-only] [--floor-gb N]
  continuity check (--config CFG | --store DB) --out SCRATCH_DIR [--native-goals FILE] [--destination-goals FILE] [--media-archive DIR] [--store-only]
  continuity import BUNDLE (--config CFG | --store DB) [--handover ID]
  continuity summary BUNDLE
  continuity prepare-r2 --config CFG --topic CHAT:THREAD
  continuity goals --config CFG --topic CHAT:THREAD
  continuity next --config CFG --topic CHAT:THREAD
  continuity goal-clear --config CFG --topic CHAT:THREAD
  continuity goal-restore --config CFG --topic CHAT:THREAD --from GOALS --move ID
Every write must leave the storage floor free (default 100 GiB).";

struct Args {
    positional: Vec<String>,
    options: BTreeMap<String, String>,
    flags: BTreeSet<String>,
}

fn parse(args: &[String]) -> Result<Args> {
    let mut parsed = Args {
        positional: Vec::new(),
        options: BTreeMap::new(),
        flags: BTreeSet::new(),
    };
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if matches!(a.as_str(), "--all" | "--exact" | "--store-only") {
            parsed.flags.insert(a.clone());
        } else if let Some(name) = a.strip_prefix("--") {
            let value = args
                .get(i + 1)
                .with_context(|| format!("--{name} needs a value\n{USAGE}"))?;
            parsed.options.insert(name.to_owned(), value.clone());
            i += 1;
        } else {
            parsed.positional.push(a.clone());
        }
        i += 1;
    }
    Ok(parsed)
}

fn store_path(args: &Args) -> Result<PathBuf> {
    match (args.options.get("store"), args.options.get("config")) {
        (Some(store), None) => Ok(PathBuf::from(store)),
        (None, Some(config)) => {
            // Only the store path is read; nothing else of the profile is loaded.
            let value: toml::Value = toml::from_str(&std::fs::read_to_string(config)?)?;
            let db = PathBuf::from(
                value
                    .get("db_path")
                    .and_then(toml::Value::as_str)
                    .context("The profile has no db_path")?,
            );
            Ok(if db.is_relative() {
                Path::new(config)
                    .parent()
                    .unwrap_or(Path::new("."))
                    .join(db)
            } else {
                db
            })
        }
        _ => bail!("Give exactly one of --store or --config\n{USAGE}"),
    }
}

/// Bytes a restore may write: the carried files, the carried rows (counted
/// as their JSON size, which bounds their SQLite size), the engine's empty
/// schema, and the same again for the WAL during the insert.
fn restore_estimate(bundle: &Value) -> u64 {
    let files: u64 = bundle["files"]
        .as_object()
        .map_or(0, |f| f.values().filter_map(|v| v["bytes"].as_u64()).sum());
    let rows = serde_json::to_vec(&bundle["tables"]).map_or(0, |v| v.len() as u64);
    (files + rows).saturating_mul(2) + 16 * 1024 * 1024
}

/// The destination adapter's own goal reads, by native session
/// ('--destination-goals FILE'), independent of the bundle.
fn destination_goal_reads(args: &Args) -> Result<Value> {
    match args.options.get("destination-goals") {
        Some(path) => Ok(serde_json::from_slice(&std::fs::read(path)?)?),
        None => Ok(Value::Null),
    }
}

/// The exit status of verify and restore: a mismatched native goal or an
/// inexact store always fails; unverified native goals fail unless the
/// caller accepts the store verdict alone ('--store-only').
fn verdict(report: &Value, args: &Args) -> Result<()> {
    ensure!(
        report["native_goals"]["mismatched"]
            .as_array()
            .is_none_or(Vec::is_empty),
        "A native goal differs at the destination"
    );
    ensure!(
        report["store_restored_exactly"] == json!(true),
        "Continuity verify failed"
    );
    ensure!(
        report["ok"] == json!(true) || args.flags.contains("--store-only"),
        "Store restored exactly; native goals not verified (no destination adapter read). Pass --store-only to accept the store verdict alone"
    );
    Ok(())
}

/// The adapter's goal reads, by native session ('--native-goals FILE').
fn native_goal_reads(args: &Args) -> Result<Value> {
    match args.options.get("native-goals") {
        Some(path) => Ok(serde_json::from_slice(&std::fs::read(path)?)?),
        None => Ok(Value::Null),
    }
}

fn floor(args: &Args) -> Result<u64> {
    Ok(args
        .options
        .get("floor-gb")
        .map(|v| v.parse())
        .transpose()?
        .unwrap_or(100))
}

/// The 'continuity' command. Prints one JSON document; the exit status is the verdict.
pub(crate) fn cli(args: &[String]) -> Result<()> {
    let command = args.first().map(String::as_str).unwrap_or_default();
    let args = parse(args.get(1..).unwrap_or_default())?;
    let print = |v: &Value| println!("{}", serde_json::to_string_pretty(v).expect("json"));
    match command {
        // R2 step 5 (core M4 review r11, M5 review r1): the selected topic's
        // open session requests enter the ledger, by id, before its owner
        // changes; only for a topic opted in by the profile and with a
        // handover to the new engine in progress.
        "prepare-r2" => {
            let config_path = args.options.get("config").context(USAGE)?;
            let topic = args.options.get("topic").context(USAGE)?;
            let (chat, thread) = topic.split_once(':').context("--topic CHAT:THREAD")?;
            let (chat, thread): (i64, i64) = (chat.parse()?, thread.parse()?);
            let config: crate::config::Config =
                toml::from_str(&std::fs::read_to_string(config_path)?)?;
            let flag = config
                .engine_flag
                .context("The profile has no [engine_flag]")?;
            let key = daimon_engine_flag::ConversationKey::topic(chat, thread);
            anyhow::ensure!(
                flag.old_engine_off || flag.topics.iter().any(|t| t == "*" || t == key.as_str()),
                "{key} is not opted in to the engine flag ([engine_flag] topics)"
            );
            let mut ledger = daimon_engine_flag::FlagStore::open(&flag.store)?;
            let handover = ledger
                .handover(&key)?
                .filter(|h| h.to == daimon_engine_flag::Engine::New)
                .with_context(|| format!("No handover of {key} to the new engine in progress"))?;
            let conn = open_read_only(&store_path(&args)?)?;
            let caller = crate::models::SessionKey::new(chat, Some(thread));
            let mut registered = Vec::new();
            for o in crate::store::open_requests_on(&conn, Some(caller))? {
                ledger.register_obligation(&o, crate::engine_flag::now())?;
                registered.push(o.id);
            }
            // `crosses`: this Gateway hands over what a Topic that moves by
            // itself leaves open (`routing::cross_moved`).
            print(
                &json!({"ok": true, "handover": handover.id, "registered": registered, "crosses": true}),
            );
        }
        "goals" => print(&goals::read(&args)?),
        "next" => print(&next::read(&args)?),
        "goal-clear" => print(&goals::clear(&args)?),
        "goal-restore" => print(&goals::restore(&args)?),
        "snapshot" => {
            let out = PathBuf::from(args.options.get("out").context(USAGE)?);
            let bytes = snapshot(&store_path(&args)?, &out, floor(&args)?)?;
            print(&json!({"ok": true, "snapshot_bytes": bytes}));
        }
        "export" => {
            let store = store_path(&args)?;
            let out = PathBuf::from(args.options.get("out").context(USAGE)?);
            let selector = match (
                args.options.get("topic"),
                args.options.get("session"),
                args.flags.contains("--all"),
            ) {
                (Some(topic), None, false) => {
                    let (chat, thread) = topic.split_once(':').context("--topic CHAT:THREAD")?;
                    Some(Selector::Topic {
                        chat: chat.parse()?,
                        thread: thread.parse()?,
                    })
                }
                (None, Some(id), false) => Some(Selector::Session(id.parse()?)),
                (None, None, true) => None,
                _ => bail!("Select one of --topic, --session or --all\n{USAGE}"),
            };
            // An export only reads: the ledger is written by `prepare-r2`
            // (M5 review r1), never here.
            let goals = native_goal_reads(&args)?;
            let mut written = Vec::new();
            let (mut with_losses, mut inconclusive) = (0, 0);
            if selector.is_none() {
                std::fs::create_dir_all(&out)?;
            }
            // One bundle in memory at a time; each is written before the next is built.
            let archive = args.options.get("media-archive").map(PathBuf::from);
            let missing = args.options.get("already-missing").map(PathBuf::from);
            let missing = missing.as_deref().map(AlreadyMissing::read).transpose()?;
            let media = Media {
                archive: archive.as_deref(),
                missing: missing.as_ref(),
            };
            let count = export_each(
                &store,
                &files_root_of(&store),
                selector,
                &goals,
                media,
                |bundle| {
                    let path = if selector.is_some() {
                        out.clone()
                    } else {
                        out.join(format!(
                            "conversation-{}.continuity.json.gz",
                            bundle["conversation"]["session"]
                        ))
                    };
                    let bytes = write_bundle(&bundle, &path, floor(&args)?)?;
                    with_losses +=
                        usize::from(bundle["losses"].as_array().is_some_and(|l| !l.is_empty()));
                    inconclusive += usize::from(
                        bundle["inconclusive"]
                            .as_array()
                            .is_some_and(|l| !l.is_empty()),
                    );
                    let mut entry = json!({"bundle_bytes": bytes, "summary": summary(&bundle)});
                    for field in ["losses", "inconclusive"] {
                        if bundle[field].as_array().is_some_and(|l| !l.is_empty()) {
                            entry["conversation"] = bundle["conversation"]["session"].clone();
                            entry[field] = bundle[field].clone();
                        }
                    }
                    written.push(entry);
                    Ok(())
                },
            )?;
            let ok = with_losses == 0 && inconclusive == 0;
            print(
                &json!({"ok": ok, "conversations": count, "conversations_with_losses": with_losses,
                "conversations_inconclusive": inconclusive, "bundles": written}),
            );
            // The report and every sound bundle are kept; the exit status still fails.
            ensure!(
                ok,
                "{with_losses} conversations with contractual losses, {inconclusive} inconclusive"
            );
        }
        "check" => {
            // R1 for a whole body: every conversation is exported, verified
            // exactly against the same store, restored into an empty store and
            // verified exactly there. Restored stores are removed afterwards.
            let store = store_path(&args)?;
            let out = PathBuf::from(args.options.get("out").context(USAGE)?);
            std::fs::create_dir_all(&out)?;
            let goals = native_goal_reads(&args)?;
            let destination = destination_goal_reads(&args)?;
            let expected = {
                let conn = open_read_only(&store)?;
                conversations(&conn, None)?.len()
            };
            let (mut exported, mut verified, mut restored) = (0, 0, 0);
            let (mut goals_verified, mut goals_unverified, mut goals_mismatched) = (0, 0, 0);
            let mut results = Vec::new();
            let archive = args.options.get("media-archive").map(PathBuf::from);
            export_each(
                &store,
                &files_root_of(&store),
                None,
                &goals,
                Media {
                    archive: archive.as_deref(),
                    missing: None,
                },
                |bundle| {
                    exported += 1;
                    let session = bundle["conversation"]["session"].clone();
                    let report = verify_with(
                        &bundle,
                        &store,
                        &files_root_of(&store),
                        true,
                        archive.as_deref(),
                        &destination,
                    )?;
                    let scratch = out.join(format!("restored-{session}"));
                    ensure_floor(&out, restore_estimate(&bundle), floor(&args)?)?;
                    let db = restore(&bundle, &scratch)?;
                    let again =
                        verify_with(&bundle, &db, &db, true, archive.as_deref(), &destination)?;
                    std::fs::remove_dir_all(&scratch)?;
                    verified += usize::from(report["store_restored_exactly"] == json!(true));
                    restored += usize::from(again["store_restored_exactly"] == json!(true));
                    goals_verified += report["native_goals"]["verified"]
                        .as_array()
                        .map_or(0, Vec::len);
                    goals_unverified += report["native_goals"]["unverified"]
                        .as_array()
                        .map_or(0, Vec::len);
                    goals_mismatched += report["native_goals"]["mismatched"]
                        .as_array()
                        .map_or(0, Vec::len)
                        + again["native_goals"]["mismatched"]
                            .as_array()
                            .map_or(0, Vec::len);
                    results.push(json!({"session": session, "store_exact": report["store_restored_exactly"],
                    "restored_store_exact": again["store_restored_exactly"], "continuity_verified": report["ok"],
                    "inconclusive": report["inconclusive"], "native_goals_unverified": report["unknown"],
                    "losses": bundle["losses"].as_array().map_or(0, Vec::len),
                    "rows": report["rows_carried"], "originals": report["originals"], "files": report["files"],
                    "failures": report["failures"].as_array().map(|f| f.len()).unwrap_or(0) + again["failures"].as_array().map(|f| f.len()).unwrap_or(0)}));
                    Ok(())
                },
            )?;
            let store_ok = expected == exported && exported == verified && verified == restored;
            // Two separate verdicts: the store restored exactly, and the native
            // goals read through the adapters on both sides and equal.
            let goals_ok = goals_unverified == 0 && goals_mismatched == 0;
            print(
                &json!({"ok": store_ok && goals_ok, "store_restored_exactly": store_ok,
                "native_goals_verified": goals_ok, "expected": expected, "exported": exported,
                "store_verified_exactly": verified, "store_restored_and_verified_exactly": restored,
                "native_goals": {"verified": goals_verified, "unverified": goals_unverified, "mismatched": goals_mismatched},
                "conversations": results}),
            );
            ensure!(
                goals_mismatched == 0,
                "A native goal differs at the destination"
            );
            ensure!(
                store_ok,
                "Not every conversation of this store restored exactly"
            );
            ensure!(
                goals_ok || args.flags.contains("--store-only"),
                "Store restored exactly; native goals not verified (no destination adapter read). Pass --store-only to accept the store verdict alone"
            );
        }
        "verify" => {
            let bundle = read_bundle(Path::new(args.positional.first().context(USAGE)?))?;
            let store = store_path(&args)?;
            let archive = args.options.get("media-archive").map(PathBuf::from);
            let report = verify_with(
                &bundle,
                &store,
                &files_root_of(&store),
                args.flags.contains("--exact"),
                archive.as_deref(),
                &destination_goal_reads(&args)?,
            )?;
            print(&report);
            verdict(&report, &args)?;
        }
        "import" => {
            let bundle = read_bundle(Path::new(args.positional.first().context(USAGE)?))?;
            // With --config, the profile's interaction routes and engine flag.
            let config = args
                .options
                .get("config")
                .map(|p| -> Result<crate::config::Config> {
                    Ok(toml::from_str(&std::fs::read_to_string(p)?)?)
                })
                .transpose()?;
            let handover = args.options.get("handover").map(String::as_str);
            let report = import_with(&bundle, &store_path(&args)?, config.as_ref(), handover)?;
            print(&report);
            ensure!(
                report["ok"] == json!(true),
                "Continuity import is not exact"
            );
        }
        "restore" => {
            let bundle = read_bundle(Path::new(args.positional.first().context(USAGE)?))?;
            let into = PathBuf::from(args.options.get("into").context(USAGE)?);
            ensure_floor(
                into.parent().unwrap_or(Path::new(".")),
                restore_estimate(&bundle),
                floor(&args)?,
            )?;
            let db = restore(&bundle, &into)?;
            let archive = args.options.get("media-archive").map(PathBuf::from);
            let report = verify_with(
                &bundle,
                &db,
                &db,
                true,
                archive.as_deref(),
                &destination_goal_reads(&args)?,
            )?;
            print(&json!({"ok": report["ok"], "verify": report}));
            verdict(&report, &args)?;
        }
        "summary" => print(&summary(&read_bundle(Path::new(
            args.positional.first().context(USAGE)?,
        ))?)),
        _ => bail!("{USAGE}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests;
