use std::{
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Context, Result, anyhow};
use chrono::{Duration, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

mod acceptance_reactions;
mod artifacts;
pub(crate) use artifacts::ArtifactRecord;
mod conversation_entry;
mod conversation_inputs;
pub(crate) use conversation_inputs::{LIVE_RECEIPT, PortableSteerBegin, PrivateMatrixOrigin};
mod conversation_routing;
pub(crate) use conversation_routing::ChoiceDecision;
pub use conversation_routing::{
    ConversationFocus, ConversationReply, ConversationRouteAction, ConversationRouting,
};
mod conversation_requests;
pub use conversation_requests::ConversationRequest;
mod coordination_graph;
pub(crate) use coordination_graph::OPERATION as COORDINATION_GRAPH;
mod creation;
pub(crate) use creation::{TelegramUpdateAdmission, interaction_profile_on};
mod dialogue;
pub(crate) use dialogue::EntryExecution;
mod goal_alerts;
mod goal_controls;
mod scoped_maintenance;
pub(crate) use scoped_maintenance::MaintenancePlan;
mod gateway_goals;
mod goal_delegations;
mod goal_recovery;
mod goal_retries;
pub use goal_retries::GoalRecoveryPolicy;
pub(crate) use goal_retries::GoalRetry;
mod heartbeat;
#[cfg(test)]
pub use heartbeat::HeartbeatReportSource;
pub(crate) use heartbeat::producer::Check as HeartbeatCheck;
pub(crate) use heartbeat::producer::MESSAGING_BUSY_BOUND_MS;
pub use heartbeat::{
    HeartbeatCommand, HeartbeatInboxSource, HeartbeatLane, HeartbeatProducerContract,
    HeartbeatPurpose, HeartbeatResources, HeartbeatReviewContract, HeartbeatReviewTask,
};
mod execution;
mod general_deliveries;
pub(crate) use general_deliveries::{
    GENERAL_ANCHOR_PREFIX, GOAL_KIND, GeneralDeliveryRecord, GeneralRunningSource,
    MAX_GENERAL_DELIVERY_BYTES, SESSION_RETURN_KIND, TRIBU_KIND, general_delivery_id,
};

tokio::task_local! {
    /// The local turn of a portable (Claude) integrating execution while it
    /// runs a controller operation; it may select its own active original.
    pub(crate) static PORTABLE_ORIGINAL_TURN: Option<i64>;
}
pub(crate) mod instance_takeover;
mod integrator_stream;
pub(crate) use integrator_stream::PAGE_BOUND as INTEGRATOR_STREAM_PAGE;
mod interaction;
mod interactions;
mod late_originals;
mod silence;
pub(crate) use gateway_goals::GOAL_CHANNEL;
pub(crate) use silence::{
    CircuitIncident, CircuitOutcome, CircuitPolicy, WaitingOriginal, cause_words,
    circuit_probe_after, human_channel,
};
mod live_context;
mod live_tasks;
mod maintenance_writer_hold;
pub(crate) use late_originals::{LATE_AUTHOR, LATE_CHANNEL, LateHeader, LateWindow, utc_minute};
pub(crate) use routed_portable::QuotaContinuation;
mod original_delivery;
pub use goal_controls::{GoalAction, GoalPlan};
pub use goal_delegations::GoalDelegationUpdate;
pub(crate) use live_context::{
    LiveContextCommand, invalid_native_command as invalid_live_context_command,
    rejection as live_context_rejection,
};
pub use live_tasks::LiveTaskActor;
mod matrix;
mod merging;
mod new_core;
pub(crate) use matrix::foreground::{
    ClaudeContinuation, WeCommission, WeOriginal, WePhase, WeSelection, valid_claude_scope,
};
pub(crate) use matrix::inbox::{
    Page as MatrixInboxPage, ReadFailure as MatrixInboxReadFailure,
    Selection as MatrixInboxSelection,
};
pub(crate) use matrix::publication::{
    PublicationCompletion, PublicationConfig, PublicationRequest,
};
pub(crate) use matrix::response::Command as MatrixResponseCommand;
pub use matrix::{MatrixAuthor, MatrixReadPage, MatrixReturn, MatrixSubmission};
pub(crate) mod model_activation;
mod portable_rollout;
mod rollout_continuation;
mod routed_portable;
pub(crate) use routed_portable::ClaudeQuotaArm;
pub(crate) use routed_portable::{
    AGY_PROPOSAL_CHANGED, AgyProposalChanged, ClaudeContextUnavailable,
    ClaudeGoalResumeUnavailable, RoutedOutputAnchor, RoutedStartupEvidence, album_text,
};
#[cfg(target_os = "linux")]
pub(crate) use routed_portable::{ConsoleTerminalReceipt, ConsoleUnansweredReceipt};
#[cfg(target_os = "linux")]
pub(crate) use routed_portable::{ResidentControllerClaim, ResidentRecovery};
mod routing;
mod session_requests;
mod team_board;
pub(crate) use session_requests::acknowledgements::ClarificationReceipt;
pub(crate) use session_requests::{
    CrossReturn, MAX_CONTINUATION_BYTES, MAX_LOCAL_SESSION_DEPENDENCIES, MovedRequest,
    NewEngineStanding, NewEngineState, SessionDependencyLimit, SessionRequest,
    cross_instruction_on, cross_return_on, open_requests_on, reconcile_requests_on,
};
mod workflows;
pub(crate) use workflows::{
    ReturnDispatch, WORKFLOW_CAPACITY_ERROR, WorkflowReturnSuperseded,
    rejection as workflow_rejection,
};
pub use workflows::{WorkflowPlan, WorkflowStep};

/// [`Store::mark_person_stopped`] under a store lock already held.
pub(crate) fn mark_person_stopped_on(conn: &Connection, turn: i64) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO bot_state(key,value)
         SELECT 'person_stopped_turn:'||id,'true' FROM turns WHERE id=?1 AND status='running'",
        [turn],
    )?;
    Ok(())
}

fn record_turn_started_on(
    conn: &Connection,
    session: i64,
    request: &TurnRequest,
    root: Option<&str>,
) -> Result<i64> {
    anyhow::ensure!(
        !session_archive::session_archived_on(conn, session)?,
        "The session is archived; restore it before sending work"
    );
    if let Some(id) = root {
        anyhow::ensure!(
            interaction::queued_root_allowed_on(conn, id, request, session)?,
            "Selected routed execution changed before the local turn was started"
        );
    }
    conn.execute("INSERT INTO turns(session_id,from_user_id,prompt,review_json,status,started_at,completed_at,assistant_text,execution_generation)
        VALUES(?1,?2,?3,?4,'running',?5,NULL,NULL,(SELECT generation FROM conversation_entry_generations WHERE session_id=?1))",params![session,request.from_user_id,request.prompt,serde_json::to_string(&request.review_mode)?,now_string()])?;
    let id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO bot_state(key,value) VALUES(?1,?2)",
        params![
            format!("execution_root:{id}"),
            serde_json::to_string(&root)?
        ],
    )?;
    Ok(id)
}

fn claude_renewal_cutoff_on(conn: &Connection, local: i64) -> Result<i64> {
    // A staged migration continuity seed (pending or consumed) also renews
    // the native session (not the history an R3 import prepared: that is
    // context for the same session, M5 review r3): a topic moved to a new Claude worker, for example
    // from the SDK worker to a Code Mode console, starts a fresh native
    // session that carries the seed instead of resuming one that existed
    // when the seed was staged. A withdrawn seed fences nothing.
    Ok(conn
        .query_row(
            "SELECT max(cutoff) FROM (
               SELECT max(r.predecessor_turn) AS cutoff FROM turns t JOIN claude_native_renewals r
                 ON r.session_id=t.session_id AND r.generation=t.execution_generation
                WHERE t.id=?1 AND t.execution_harness='claude'
               UNION ALL
               SELECT max(p.id) FROM turns t
                 JOIN claude_continuity_seeds c ON c.session_id=t.session_id AND c.state IN ('pending','consumed')
                  AND c.origin<>'engine_history'
                 JOIN turns p ON p.session_id=t.session_id AND p.id<t.id
                  AND julianday(p.started_at)<=julianday(c.created_at)
                WHERE t.id=?1 AND t.execution_harness='claude')",
            [local],
            |row| row.get::<_, Option<i64>>(0),
        )?
        .unwrap_or(0))
}

// A portable topic keeps the latest native session after its explicit renewal.
// A turn whose worker proved that it wrote nothing names no session.
fn topic_native_predecessor_on(conn: &Connection, local: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT prior.native_thread_id FROM turns active JOIN turns prior
           ON prior.session_id=active.session_id
          AND prior.execution_generation=active.execution_generation
          AND prior.execution_harness=active.execution_harness
         WHERE active.id=?1 AND prior.id<active.id AND prior.id>?2 AND prior.native_thread_id IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM bot_state WHERE key='claude_console_unreleased:'||prior.id
             AND value=json_quote(prior.resident_attempt))
         ORDER BY prior.id DESC LIMIT 1",
            params![local, claude_renewal_cutoff_on(conn, local)?],
            |row| row.get(0),
        )
        .optional()?)
}

/// The worker's own word that it wrote nothing of an input that Gateway had
/// committed: it ended before the write, or its draft never reached Enter.
fn proven_unsubmitted(outcome: &serde_json::Value) -> bool {
    outcome["phase"] == "not_submitted"
        && matches!(
            outcome["reason"].as_str(),
            Some("gateway_submission_not_recorded" | "console_draft_not_submitted")
        )
}

/// The one input of this turn, over a Claude turn `t`: a delivery or a
/// message of the person, with nothing else steered into it.
const CARRIES_ONE_INPUT: &str = "(SELECT count(*) FROM (
    SELECT id FROM general_deliveries WHERE local_turn=t.id
    UNION ALL SELECT id FROM conversation_inputs WHERE local_turn=t.id))=1";

/// A turn of the general whose worker proved that it wrote nothing takes the
/// marker of an original that was never released: the session goes on from
/// the turn before it. False when anything may have reached the session.
fn retain_unsubmitted_general_turn_on(
    tx: &Connection,
    local: i64,
    outcome: &serde_json::Value,
) -> Result<bool> {
    if !proven_unsubmitted(outcome) {
        return Ok(false);
    }
    // A worker that ended before the write names no session.
    let unnamed = outcome["reason"] == "gateway_submission_not_recorded"
        && outcome.get("sessionId").is_none_or(|id| id.is_null());
    Ok(tx.execute(
        &format!(
            "INSERT INTO bot_state(key,value)
             SELECT 'claude_console_unreleased:'||t.id,json_quote(t.resident_attempt) FROM turns t
              WHERE t.id=?1 AND t.execution_harness='claude' AND t.native_thread_id IS NOT NULL
                AND (?3 OR t.native_thread_id=?2) AND {CARRIES_ONE_INPUT}"
        ),
        params![local, outcome["sessionId"].as_str(), unnamed],
    )? == 1)
}

/// The marker a console loop-guard stop leaves on its Claude turn: the
/// native session it stopped. The worker closed the turn from the guard's
/// own record as an interrupt Gateway did not send (with its receipt, the
/// cancelled list and the same session), so the session is at a confirmed
/// interrupt boundary even when the turn has no root instruction, as a
/// heartbeat or another general delivery has none.
pub(crate) const CLAUDE_LOOP_GUARD_STOP: &str = "claude_loop_guard_stop:";

fn retain_claude_loop_guard_stop_on(
    tx: &Connection,
    local: i64,
    outcome: &serde_json::Value,
) -> Result<()> {
    if outcome["phase"] != "interrupted"
        || outcome["reason"] != "console_loop_guard_stopped"
        || !outcome["cancelled"].is_array()
    {
        return Ok(());
    }
    let Some(native) = outcome["sessionId"].as_str() else {
        return Ok(());
    };
    tx.execute(
        "INSERT OR IGNORE INTO bot_state(key,value)
         SELECT ?1||id,json_quote(native_thread_id) FROM turns
          WHERE id=?2 AND execution_harness='claude' AND native_thread_id=?3",
        params![CLAUDE_LOOP_GUARD_STOP, local, native],
    )?;
    Ok(())
}

impl Store {
    pub(crate) fn topic_native_predecessor(&self, local: i64) -> Result<Option<String>> {
        topic_native_predecessor_on(&self.conn.lock().expect("store mutex poisoned"), local)
    }
}

fn retain_claude_session_usage_on(
    tx: &Connection,
    local: i64,
    outcome: &serde_json::Value,
) -> Result<()> {
    #[derive(serde::Deserialize, serde::Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct SessionUsage {
        result_id: Uuid,
        input_tokens: u64,
        output_tokens: u64,
        cache_read_input_tokens: u64,
        cache_creation_input_tokens: u64,
    }

    if !matches!(
        outcome["phase"].as_str(),
        Some("completed" | "interrupted" | "uncertain" | "subscription_limited")
    ) {
        return Ok(());
    }
    let (Some(session), Some(raw)) = (outcome["sessionId"].as_str(), outcome.get("sessionUsage"))
    else {
        return Ok(());
    };
    let Ok(usage) = serde_json::from_value::<SessionUsage>(raw.clone()) else {
        return Ok(());
    };
    const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
    if [
        usage.input_tokens,
        usage.output_tokens,
        usage.cache_read_input_tokens,
        usage.cache_creation_input_tokens,
    ]
    .into_iter()
    .any(|count| count > MAX_SAFE_INTEGER)
    {
        return Ok(());
    }
    tx.execute(
        "UPDATE turns SET native_session_usage=?3
        WHERE id=?1 AND execution_harness='claude' AND native_thread_id=?2
          AND status='running' AND native_session_usage IS NULL",
        params![local, session, serde_json::to_string(&usage)?],
    )?;
    Ok(())
}

/// The model the native provider reported for the turn's root reply.
fn retain_native_model_on(tx: &Connection, local: i64, outcome: &serde_json::Value) -> Result<()> {
    let (Some(session), Some(model)) = (
        outcome["sessionId"].as_str(),
        outcome["nativeModel"]
            .as_str()
            .filter(|model| crate::app::valid_model_label(model)),
    ) else {
        return Ok(());
    };
    tx.execute(
        "UPDATE turns SET native_model=?3
        WHERE id=?1 AND native_thread_id=?2 AND status='running' AND native_model IS NULL",
        params![local, session, model],
    )?;
    Ok(())
}
mod stopping;
mod voice;
pub use conversation_inputs::{
    ConversationInput, ConversationInputEvent, ConversationPlayback, ConversationVoice,
};
pub(crate) use stopping::stop_fences;
pub use stopping::{StopOperation, StopTarget};
mod continuity_seed;
mod general_quota;
mod lean_resume;
mod native_recovery;
mod nexus;
mod observer;
mod observer_cards;
mod project_checkpoint;
pub(crate) mod provider_quota;
mod retired_fallback;
mod workspace_migration;
pub(crate) use continuity_seed::{
    CONTINUITY_SEED_MAX, ContinuitySeed, ENGINE_HISTORY_HEADER, ENGINE_HISTORY_ORIGIN,
    staged_continuity_seed_on, validate_seed,
};
pub(crate) use general_quota::{GeneralQuotaRefusal, QUOTA_KIND};
#[cfg(test)]
pub(crate) use project_checkpoint::continuity_fixture as checkpoint_fixture;
pub(crate) use project_checkpoint::{ProjectEvidence, ProjectShadowCommand, ProjectStartup};
pub(crate) use workspace_migration::{WorkspaceMigration, WorkspaceRelocation};
mod observer_freshness;
mod presentation;
pub use observer::SessionObservation;
pub use observer_cards::{ObserverCard, ObserverPreparation};
pub use observer_freshness::ObserverFreshness;
mod identity_alerts;
mod new_topic_harness;
mod repetition_guard;
mod session_archive;
mod topic_failure_alerts;
pub(crate) mod topic_publications;
mod topics;
mod tribu;
mod turn_failure_guard;
mod uncertain_notices;
mod unopened;
mod unsent_messages;
pub(crate) use identity_alerts::IdentityAlert;
pub use interactions::{HumanInteraction, TaskWithdrawal};
pub(crate) use new_topic_harness::{NewTopicPolicy, next_harness_on};
pub(crate) use repetition_guard::{RepetitionObservation, RepetitionTrip, ReplyEvent};
pub(crate) use session_archive::{ArchiveAction, ArchiveScope, Decision, Unsettled};
pub(crate) use topic_failure_alerts::{
    TopicAlertStage, TopicFailureAlert, console_blocked as topic_console_blocked,
};
pub use tribu::TribuAdmission;
pub(crate) use turn_failure_guard::NoticeVoice;
pub(crate) use uncertain_notices::{
    GoneClaudeWriter, RoutedSettlement, unconfirmed_correction, unconfirmed_request,
};

use crate::{
    config::{CodexConfig, SearchMode},
    models::{
        CollaborationMode, ReviewRequest, SessionKey, SessionRecord, TurnRequest, UserRecord,
        UserRole,
    },
};

pub const INSTANCE_LOCK_LOST_ERROR: &str = "Telecodex database instance lock was lost";

/// Core M4: retained returns from outside this engine (see
/// `Store::engine_flag_return_retain`). One row per return; bounded by the
/// conversation's returns.
pub(crate) const ENGINE_FLAG_RETURNS: &str = "CREATE TABLE IF NOT EXISTS engine_flag_returns(
    dedup TEXT PRIMARY KEY, chat_id INTEGER NOT NULL, thread_id INTEGER NOT NULL, human_id INTEGER NOT NULL,
    text TEXT NOT NULL, phase TEXT NOT NULL, updated_at TEXT NOT NULL)";

/// Retained returns a topic's route refused for good (`phase='refused'`):
/// the cause, and the route it was refused under; retried only once the
/// topic's route differs.
pub(crate) const ENGINE_FLAG_RETURN_REFUSALS: &str =
    "CREATE TABLE IF NOT EXISTS engine_flag_return_refusals(
    dedup TEXT PRIMARY KEY, route TEXT NOT NULL, cause TEXT NOT NULL, at TEXT NOT NULL)";

/// The channel of a retained return carried to a portable topic as an
/// attributed local input (its event id is `flag-return:<dedup>`).
pub(crate) const FLAG_RETURN_CHANNEL: &str = "local-attention-return";

/// A retained return due: (rowid, dedup, conversation, human, text).
pub type FlagReturnRow = (i64, String, SessionKey, i64, String);

/// Core rewrite entry (SabioAstra's #1582 review, item 5): the local turn
/// that serves a consultation from the new core (`obligation:<id>`), written
/// in the same transaction that records the turn, at the return's
/// submission point (`submitting`). The consultation's answer is that
/// turn's result, whatever later turns quote. A return proven unsent goes
/// back to `retained` without its link (`engine_flag_return_outcome`), so
/// its next submission links its own turn.
pub(crate) const ENGINE_FLAG_RETURN_TURNS: &str =
    "CREATE TABLE IF NOT EXISTS engine_flag_return_turns(
    dedup TEXT PRIMARY KEY, turn INTEGER NOT NULL UNIQUE, linked_at TEXT NOT NULL)";

/// Links a retained consultation to the local turn just recorded for it, in
/// the caller's transaction (other retained returns need no link). Refused,
/// and the turn with it, unless the return is at its submission point for
/// that turn's conversation; never linked to a second turn.
pub(crate) fn link_flag_return_on(conn: &Connection, dedup: &str, turn: i64) -> Result<()> {
    if !dedup.starts_with("obligation:") {
        return Ok(());
    }
    conn.execute_batch(ENGINE_FLAG_RETURNS)?;
    conn.execute_batch(ENGINE_FLAG_RETURN_TURNS)?;
    let submitting: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM engine_flag_returns r JOIN sessions s
           ON s.chat_id=r.chat_id AND s.thread_id=r.thread_id JOIN turns t ON t.session_id=s.id
         WHERE r.dedup=?1 AND r.phase='submitting' AND t.id=?2)",
        params![dedup, turn],
        |r| r.get(0),
    )?;
    anyhow::ensure!(
        submitting,
        "The consultation is not at its submission point for this conversation's turn"
    );
    conn.execute(
        "INSERT INTO engine_flag_return_turns(dedup,turn,linked_at) VALUES(?1,?2,?3)",
        params![dedup, turn, now_string()],
    )
    .context("The consultation is already served by another turn")?;
    Ok(())
}

/// Core M5 (C3 on the way back, M5 reviews r1 and r2): the history an R3
/// import prepared for a topic's session (the turns the other engine served),
/// keyed by the handover. Given as context to each native input of the session
/// until the turn it was attached to completes (`carried_turn`, then `consumed`).
/// A handover whose history resolved elsewhere keeps the link (M5 review r4):
/// `seed` (the Claude continuity seed it resolved to) or `link` (the earlier
/// handover's row with the same content), the target in `seed`.
pub(crate) const ENGINE_FLAG_HISTORY: &str = "CREATE TABLE IF NOT EXISTS engine_flag_history(
    handover TEXT NOT NULL, session_id INTEGER NOT NULL, chat_id INTEGER NOT NULL, thread_id INTEGER NOT NULL,
    text TEXT NOT NULL, turns TEXT NOT NULL, state TEXT NOT NULL, carried_turn INTEGER, consumed_turn INTEGER,
    seed TEXT, updated_at TEXT NOT NULL, PRIMARY KEY(handover, session_id))";

/// A consultation from the new core whose turn here has ended (see
/// `Store::engine_flag_obligation_answers`).
pub struct ObligationAnswer {
    /// The retained return's dedup (`obligation:<id>`).
    pub dedup: String,
    /// The obligation in the ledger.
    pub obligation: String,
    /// The local turn that served it.
    pub turn: i64,
    /// That turn's status.
    pub status: String,
    /// Its final answer, if any.
    pub answer: Option<String>,
}

pub struct Store {
    conn: Mutex<Connection>,
    presentation_reader: Mutex<Connection>,
    instance_id: String,
    /// The owner's harness for topics first seen from now on; see
    /// docs/interaction.md#default-harness-for-new-topics.
    new_topic_policy: std::sync::OnceLock<NewTopicPolicy>,
    /// Who owns each conversation; see `Store::moved`.
    engine_flag: std::sync::OnceLock<std::sync::Arc<crate::engine_flag::EngineFlag>>,
    /// Test databases live in temporary files that can be removed before
    /// the store closes; see `remove_orphan_sidecars`.
    #[cfg(test)]
    db_path: std::path::PathBuf,
}

fn maintenance_writer_held_on(conn: &Connection, key: SessionKey) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bot_state WHERE key=?1)",
        [format!(
            "native_writer_hold:{}:{}",
            key.chat_id, key.thread_id
        )],
        |r| r.get(0),
    )?)
}

/// Refuse to bind `key` to a directory another live conversation already
/// uses: the same working directory, or one inside (or containing) a folder
/// another conversation has claimed. Every topic keeps its own folder; a
/// retired topic holds none. See docs/topic-workspace-migration.md.
pub(crate) fn ensure_cwd_unshared_on(conn: &Connection, key: SessionKey, cwd: &Path) -> Result<()> {
    let canonical = cwd.canonicalize().ok();
    let candidates: Vec<&Path> = std::iter::once(cwd).chain(canonical.as_deref()).collect();
    let mut statement = conn.prepare(
        "SELECT thread_id, cwd, topic_folder FROM sessions s
         WHERE NOT (chat_id=?1 AND thread_id=?2)
           AND NOT EXISTS(SELECT 1 FROM bot_state b
             WHERE b.key='native_writer_hold:'||s.chat_id||':'||s.thread_id
               AND b.value LIKE 'retired-topic:%')",
    )?;
    let rows = statement.query_map(params![key.chat_id, key.thread_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    for row in rows {
        let (thread, other, folder) = row?;
        let shared = candidates.iter().any(|path| {
            *path == Path::new(&other)
                || folder
                    .as_deref()
                    .map(Path::new)
                    .is_some_and(|folder| path.starts_with(folder) || folder.starts_with(path))
        });
        anyhow::ensure!(
            !shared,
            "Another conversation (topic {thread}) already uses this directory; each topic keeps its own folder"
        );
    }
    Ok(())
}

fn validate_workspace_adoption_on(
    conn: &Connection,
    key: SessionKey,
    human: i64,
    id: i64,
) -> Result<()> {
    let eligible: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
          WHERE s.id=?1 AND s.chat_id=?2 AND s.thread_id=?3 AND s.creator_user_id=?4
            AND u.allowed=1
            AND NOT EXISTS(SELECT 1 FROM interaction_creations c WHERE c.topic=?3
              AND COALESCE(json_extract(c.doc,'$.target_chat'),c.entry_chat)=?2
              AND (c.phase IN ('topic_known','retained_topic') OR (c.phase='ready' AND c.topic_release_ready=0))))",
        params![id,key.chat_id,key.thread_id,human], |r|r.get(0),
    )?;
    anyhow::ensure!(
        eligible && !stopping::fenced_on(conn, key)? && !maintenance_writer_held_on(conn, key)?,
        "Topic changed, is held, or has an unfinished creation"
    );
    Ok(())
}

#[derive(Debug, Clone)]
pub struct SessionDefaults {
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub session_prompt: Option<String>,
    pub sandbox_mode: String,
    pub approval_policy: String,
    pub search_mode: SearchMode,
    pub add_dirs: Vec<PathBuf>,
}

impl From<&CodexConfig> for SessionDefaults {
    fn from(value: &CodexConfig) -> Self {
        Self {
            cwd: value.default_cwd.clone(),
            model: value.default_model.clone(),
            reasoning_effort: value.default_reasoning_effort.clone(),
            session_prompt: None,
            sandbox_mode: value.default_sandbox.clone(),
            approval_policy: value.default_approval.clone(),
            search_mode: value.default_search_mode,
            add_dirs: value.default_add_dirs.clone(),
        }
    }
}

impl Store {
    /// Check the selected Reports reader without bootstrapping a journal writer.
    pub(crate) fn preflight_receiving(config: &crate::config::Config) -> Result<bool> {
        let Some(interaction) = &config.interaction else {
            return Ok(false);
        };
        if !config.db_path.try_exists()? {
            return Ok(false);
        }
        let conn = Connection::open_with_flags(
            &config.db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .context("Could not open the receiving journal read-only")?;
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        let session = conn
            .query_row(
                "SELECT id FROM sessions WHERE chat_id=?1 AND thread_id=?2 AND creator_user_id=?3",
                params![
                    interaction.chat_id,
                    interaction.topic_id,
                    interaction.human_id
                ],
                |row| row.get(0),
            )
            .optional()?;
        let Some(session) = session else {
            return Ok(false);
        };
        Ok(
            heartbeat::producer::load(&conn, interaction.human_id, session)
                .context("Candidate cannot read the selected Reports record")?
                .is_some(),
        )
    }

    #[cfg(test)]
    pub fn open(db_path: &Path, admin_ids: &[i64], defaults: &SessionDefaults) -> Result<Self> {
        Self::open_with_external_bot(db_path, admin_ids, defaults, None, false)
    }

    pub(crate) fn open_with_external_bot(
        db_path: &Path,
        admin_ids: &[i64],
        defaults: &SessionDefaults,
        external_bot_id: Option<i64>,
        recover_resident: bool,
    ) -> Result<Self> {
        let mut conn = Connection::open(db_path)
            .with_context(|| format!("failed to open sqlite database {}", db_path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // Every transaction on this writer takes the write lock when it begins.
        // A deferred transaction that reads and then writes cannot wait for
        // another connection's commit: SQLite fails its upgrade at once with
        // "database is locked" (a stale WAL snapshot ignores busy_timeout), so
        // a queued or steered input could stay retained without dispatch
        // (#1281). This store's writes are already serialized by its mutex.
        conn.set_transaction_behavior(TransactionBehavior::Immediate);
        let presentation_reader =
            Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .context("Could not open the canonical presentation reader")?;
        presentation_reader.busy_timeout(std::time::Duration::from_secs(2))?;
        let instance_id = Uuid::now_v7().to_string();
        let stale_cutoff = stale_instance_cutoff();
        Self::claim_instance_lock(&mut conn, &instance_id, &stale_cutoff, external_bot_id)?;
        // Exclusive now: stop any pipe worker a departed owner left running
        // before its interrupted turns are recovered or continued.
        #[cfg(not(test))]
        {
            let registry = instance_takeover::worker_registry_dir(db_path);
            let stopped = instance_takeover::reap_departed_workers(&registry, &instance_id);
            if stopped > 0 {
                tracing::warn!(
                    stopped,
                    "stopped worker process groups left by a departed instance"
                );
            }
            instance_takeover::set_worker_registry(db_path, &instance_id);
        }
        let store = Self {
            conn: Mutex::new(conn),
            presentation_reader: Mutex::new(presentation_reader),
            instance_id,
            new_topic_policy: std::sync::OnceLock::new(),
            engine_flag: std::sync::OnceLock::new(),
            #[cfg(test)]
            db_path: db_path.to_path_buf(),
        };
        store.init_schema()?;
        #[cfg(test)]
        crate::continuity::refuse_unclassified_bot_state(&store.conn.lock().unwrap())?;
        store.init_new_topic_harness()?;
        store.init_tribu()?;
        store.init_interactions()?;
        store.init_interaction(recover_resident)?;
        store.init_artifacts()?;
        store.init_topic_publications()?;
        store.init_native_recovery()?;
        store.init_codex_project_lineage()?;
        store.init_voice()?;
        store.init_interaction_creation()?;
        store.init_routing()?;
        store.init_session_requests()?;
        store.init_team_board()?;
        store.init_workflows()?;
        store.init_workflow_returns()?;
        store.init_delivery_audiences()?;
        store.init_nexus()?;
        store.init_merging()?;
        store.init_stopping()?;
        store.init_conversation_inputs()?;
        store.init_general_deliveries()?;
        store.init_conversation_entry()?;
        store.init_live_context()?;
        store.init_native_foreground_returns()?;
        store.init_conversation_requests()?;
        store.init_native_routed_returns()?;
        store.init_matrix()?;
        store.init_matrix_publications()?;
        store.init_goal_delegations()?;
        store.init_goal_retries()?;
        store.init_gateway_goals()?;
        store.init_late_originals()?;
        store.init_goal_controls()?;
        store.reconcile_goal_retries()?;
        store.init_goal_recovery()?;
        store.init_goal_alerts()?;
        store.init_turn_failure_guard()?;
        store.init_topic_failure_alerts()?;
        store.init_identity_alerts()?;
        store.init_unopened()?;
        store.init_session_archive()?;
        store.init_repetition_guard()?;
        store.init_silence_supervision()?;
        store.init_observer_cards()?;
        store.init_project_checkpoints()?;
        store.init_workspace_migrations()?;
        store.init_continuity_seeds()?;
        store.init_provider_fallbacks()?;
        store.init_general_quota()?;
        store.init_observer_freshness()?;
        store.init_report_request_view()?;
        // After native_input_receipts and interaction_instructions exist.
        store.init_acceptance_reactions()?;
        // Last: every source table exists before its stream triggers.
        store.init_integrator_stream()?;
        // A restarted process cannot continue a previous command's activity lease.
        store.conn.lock().expect("store mutex poisoned").execute(
            "DELETE FROM bot_state WHERE key LIKE 'command_activity:%' OR key LIKE 'interaction-response-draft:%'",
            [],
        )?;
        // A restart does not authorize replaying a partially dispatched turn.
        // Keep its input available and surface uncertainty for a human retry.
        {
            let conn = store.conn.lock().expect("store mutex poisoned");
            conn.execute(
                "UPDATE incoming_updates SET status='undetermined',updated_at=?1
                 WHERE status IN ('received','processing','queued','steering','answering','started')
                 AND instance_id!=?2",
                params![now_string(), store.instance_id],
            )?;
        }
        let recovered = store.recover_interrupted_turns(recover_resident)?;
        store.seed_admins(admin_ids)?;
        store.audit(
            None,
            "startup",
            serde_json::json!({
                "admins_seeded": admin_ids,
                "interrupted_turns_recovered": recovered.interrupted_turns,
                "busy_sessions_recovered": recovered.busy_sessions,
            }),
        )?;
        if recovered.interrupted_turns > 0 || recovered.busy_sessions > 0 {
            tracing::warn!(
                "recovered {} interrupted turns and {} busy sessions from a previous process",
                recovered.interrupted_turns,
                recovered.busy_sessions
            );
        }
        if admin_ids.is_empty() {
            tracing::warn!(
                "startup_admin_ids is empty; the bot will deny everyone until an admin is inserted manually"
            );
        }
        if defaults.cwd.as_os_str().is_empty() {
            return Err(anyhow!("default cwd is empty"));
        }
        Ok(store)
    }

    fn claim_instance_lock(
        conn: &mut Connection,
        instance_id: &str,
        stale_cutoff: &str,
        external_bot_id: Option<i64>,
    ) -> Result<()> {
        let now = now_string();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Bind the configured bot and claim the same writer before recovery or
        // administrator seeding. A rejected selection must leave no journal changes.
        if let Some(selected) = external_bot_id {
            let has_bot_state: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='bot_state')",
                [],
                |row| row.get(0),
            )?;
            if has_bot_state {
                let identity: Option<String> = tx
                    .query_row(
                        "SELECT value FROM bot_state WHERE key='telegram_identity'",
                        [],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(identity) = identity {
                    let retained: crate::telegram::User = serde_json::from_str(&identity)?;
                    anyhow::ensure!(
                        retained.id == selected,
                        "External Telegram bot does not match the journal identity"
                    );
                }
            }
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS app_instance_lock(
                key TEXT PRIMARY KEY,
                instance_id TEXT NOT NULL,
                heartbeat_at TEXT NOT NULL,
                acquired_at TEXT NOT NULL
            );",
        )?;
        // Each owner's process identity, keyed by its instance. A predecessor
        // binary leaves none, so its lease keeps the stale-heartbeat rule.
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS app_instance_process(
                instance_id TEXT PRIMARY KEY,
                pid INTEGER NOT NULL,
                start_ticks INTEGER NOT NULL,
                boot_id TEXT NOT NULL,
                pid_ns TEXT NOT NULL
            );",
        )?;
        let mut changed = tx.execute(
            "INSERT INTO app_instance_lock(key, instance_id, heartbeat_at, acquired_at)
             VALUES ('main', ?1, ?2, ?2)
             ON CONFLICT(key) DO UPDATE
             SET instance_id = excluded.instance_id,
                 heartbeat_at = excluded.heartbeat_at,
                 acquired_at = excluded.acquired_at
             WHERE app_instance_lock.instance_id = excluded.instance_id
                OR app_instance_lock.heartbeat_at < ?3",
            params![instance_id, now, stale_cutoff],
        )?;
        if changed == 0 {
            // A fresh heartbeat from a holder whose process provably exited
            // (SIGKILL, crash) cannot be renewed: take the lease at once.
            let departed = tx
                .query_row(
                    "SELECT l.instance_id, l.heartbeat_at, p.pid, p.start_ticks, p.boot_id, p.pid_ns
                     FROM app_instance_lock l JOIN app_instance_process p ON p.instance_id = l.instance_id
                     WHERE l.key = 'main'",
                    [],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            instance_takeover::ProcessIdentity {
                                pid: row.get(2)?,
                                start: row.get::<_, i64>(3)? as u64,
                                boot: row.get(4)?,
                                pid_ns: row.get(5)?,
                            },
                        ))
                    },
                )
                .optional()?
                .filter(|(_, _, holder)| instance_takeover::departed(holder));
            if let Some((holder, heartbeat, process)) = departed {
                changed = tx.execute(
                    "UPDATE app_instance_lock SET instance_id = ?1, heartbeat_at = ?2, acquired_at = ?2
                     WHERE key = 'main' AND instance_id = ?3 AND heartbeat_at = ?4",
                    params![instance_id, now, holder, heartbeat],
                )?;
                if changed != 0 {
                    tracing::warn!(
                        departed_instance = %holder,
                        departed_pid = process.pid,
                        "took the journal from an instance whose process has exited"
                    );
                }
            }
        }
        if changed != 0 {
            tx.execute(
                "DELETE FROM app_instance_process WHERE instance_id <> ?1",
                params![instance_id],
            )?;
            if let Some(me) = instance_takeover::current() {
                tx.execute(
                    "INSERT OR REPLACE INTO app_instance_process(instance_id, pid, start_ticks, boot_id, pid_ns)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![instance_id, me.pid, me.start as i64, me.boot, me.pid_ns],
                )?;
            }
            tx.commit()?;
            return Ok(());
        }

        let holder = tx
            .query_row(
                "SELECT instance_id, heartbeat_at FROM app_instance_lock WHERE key = 'main'",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        let Some((holder_id, heartbeat_at)) = holder else {
            return Err(anyhow!("failed to claim Telecodex database instance lock"));
        };
        Err(anyhow!(
            "Telecodex database is already owned by live instance {holder_id} with heartbeat {heartbeat_at}"
        ))
    }

    pub fn heartbeat_instance(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let changed = conn.execute(
            "UPDATE app_instance_lock
             SET heartbeat_at = ?2
             WHERE key = 'main' AND instance_id = ?1",
            params![self.instance_id, now_string()],
        )?;
        if changed == 0 {
            return Err(anyhow!(INSTANCE_LOCK_LOST_ERROR));
        }
        Ok(())
    }

    pub fn release_instance_lock(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        release_instance_lock_for(&conn, &self.instance_id)
    }

    fn recover_interrupted_turns(&self, recover_resident: bool) -> Result<InterruptedTurnRecovery> {
        // The instance lock is already exclusively ours. Its stale threshold
        // selects ownership, not the age of work left by the departed owner.
        let now = now_string();
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let locals = {
            let mut q = tx.prepare("SELECT id FROM turns WHERE status='running' AND (NOT ?1 OR resident_attempt IS NULL)")?;
            q.query_map([recover_resident], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let interrupted_turns = tx.execute(
            "UPDATE turns SET status='failed',
             assistant_text=COALESCE(assistant_text, 'Listener restarted before local collection completed. Native execution and delivery remain unconfirmed; inspect the original before retrying.'),
             completed_at=?1 WHERE status='running' AND (NOT ?2 OR resident_attempt IS NULL)",
            params![&now, recover_resident],
        )?;
        let busy_sessions = tx.execute(
            "UPDATE sessions SET busy=0,updated_at=?1 WHERE busy!=0
              AND (NOT ?2 OR NOT EXISTS(SELECT 1 FROM turns t WHERE t.session_id=sessions.id
                    AND t.status='running' AND t.resident_attempt IS NOT NULL))",
            params![&now, recover_resident],
        )?;
        for local in locals {
            heartbeat::recover_departed_collection_on(&tx, local)?;
        }
        tx.commit()?;
        Ok(InterruptedTurnRecovery {
            interrupted_turns,
            busy_sessions,
        })
    }

    pub fn last_update_id(&self) -> Result<Option<i64>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(
            "SELECT value FROM bot_state WHERE key = 'last_update_id'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .map(|value| value.parse::<i64>().map_err(|error| anyhow!(error)))
        .transpose()
    }

    /// Admit input and its Telegram acknowledgement boundary atomically.
    /// A duplicate ID never dispatches the same input a second time.
    #[cfg(test)]
    pub fn admit_update(&self, update: &crate::telegram::Update) -> Result<bool> {
        Ok(self.admit_telegram_update(update)? != TelegramUpdateAdmission::Duplicate)
    }

    pub(crate) fn admit_telegram_update(
        &self,
        update: &crate::telegram::Update,
    ) -> Result<TelegramUpdateAdmission> {
        // Keep the original JSON compatible with the predecessor Gateway.
        // Album membership belongs only to the top-level original message.
        let mut journal_update = update.clone();
        let media_group_id = journal_update
            .message
            .as_mut()
            .and_then(|message| message.media_group_id.take());
        if let Some(message) = journal_update
            .callback_query
            .as_mut()
            .and_then(|callback| callback.message.as_mut())
        {
            message.media_group_id = None;
        }
        let forwarded_origin = journal_update
            .forwarded_origin
            .take()
            .map(|origin| serde_json::to_string(&origin))
            .transpose()?;
        let payload = serde_json::to_string(&journal_update)?;
        if payload.len()
            + media_group_id.as_ref().map_or(0, String::len)
            + forwarded_origin.as_ref().map_or(0, String::len)
            > 1_048_576
        {
            return Err(anyhow!("telegram update exceeds ingress journal bound"));
        }
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let existing: Option<(String, Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT payload_json,media_group_id,forwarded_origin_json FROM incoming_updates WHERE update_id=?1",
                params![update.update_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((existing, group, origin)) = existing {
            anyhow::ensure!(
                origin
                    .as_ref()
                    .zip(forwarded_origin.as_ref())
                    .is_none_or(|(retained, observed)| retained == observed),
                "telegram update ID forwarded origin conflict"
            );
            anyhow::ensure!(
                group
                    .as_ref()
                    .zip(media_group_id.as_ref())
                    .is_none_or(|(a, b)| a == b),
                "telegram update ID media group conflict"
            );
            if existing != payload {
                // Upgrading the poller can attach an origin observation to
                // a redelivered update. The original retained proof is immutable.
                let mut previous: serde_json::Value = serde_json::from_str(&existing)?;
                let mut incoming: serde_json::Value = serde_json::from_str(&payload)?;
                for field in ["direct_human_text", "direct_human_attachment"] {
                    previous
                        .as_object_mut()
                        .context("Invalid retained Telegram update")?
                        .remove(field);
                    incoming
                        .as_object_mut()
                        .context("Invalid Telegram update")?
                        .remove(field);
                }
                anyhow::ensure!(previous == incoming, "telegram update ID content conflict");
            }
            return Ok(TelegramUpdateAdmission::Duplicate);
        }
        let (creation_id, control) = creation::creation_scope_for_update(&tx, update)?;
        let retained = creation_id.is_some() && !control;
        tx.execute(
            "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at,topic_creation_id,topic_creation_control,media_group_id,forwarded_origin_json)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![update.update_id, payload, if retained {"retained_creation"} else {"received"},
                self.instance_id, now_string(), creation_id, control, media_group_id, forwarded_origin],
        )?;
        tx.execute(
            "INSERT INTO original_ingress_order(channel,event_id,captured_at) VALUES('telegram',?1,?2)",
            params![update.update_id.to_string(), now_string()],
        )?;
        // Capture ownership epoch with journal admission, before attachment/network work.
        tx.execute("INSERT INTO bot_state(key,value) SELECT ?,COALESCE(b.value,'initial') FROM (SELECT COALESCE((SELECT creator_user_id FROM sessions WHERE chat_id=COALESCE(json_extract(?,'$.message.chat.id'),json_extract(?,'$.callback_query.message.chat.id')) AND thread_id=COALESCE(json_extract(?,'$.message.message_thread_id'),json_extract(?,'$.callback_query.message.message_thread_id'),0)),COALESCE(json_extract(?,'$.message.from.id'),json_extract(?,'$.callback_query.from.id'))) AS human) s LEFT JOIN bot_state b ON b.key='stop_admission_epoch:'||s.human",params![format!("stop_input_epoch:{}",update.update_id),payload,payload,payload,payload,payload,payload])?;
        tx.execute(
            "INSERT INTO bot_state(key,value) VALUES('last_update_id',?1)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value
             WHERE CAST(bot_state.value AS INTEGER)<CAST(excluded.value AS INTEGER)",
            params![update.update_id.to_string()],
        )?;
        tx.commit()?;
        Ok(if retained {
            TelegramUpdateAdmission::HeldForTopic
        } else {
            TelegramUpdateAdmission::Dispatch
        })
    }

    #[cfg(test)]
    pub fn begin_update(&self, update_id: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let changed = conn.execute(
            "UPDATE incoming_updates SET status='processing',updated_at=?2
             WHERE update_id=?1 AND status='received' AND instance_id=?3",
            params![update_id, now_string(), self.instance_id],
        )?;
        if changed != 1 {
            return Err(anyhow!("telegram update is not available for dispatch"));
        }
        Ok(())
    }

    pub fn begin_question_answer(
        &self,
        update_id: i64,
        turn_id: i64,
        request_id: &crate::user_input::NativeRequestId,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let changed=tx.execute(
            "UPDATE incoming_updates SET status='answering',turn_id=?2,updated_at=?3 WHERE update_id=?1 AND status='processing' AND instance_id=?4",
            params![update_id,turn_id,now_string(),self.instance_id],
        )?;
        if changed != 1 {
            return Err(anyhow!("question input cannot be answered twice"));
        }
        tx.execute(
            "INSERT INTO question_answers(update_id,turn_id,request_id) VALUES(?1,?2,?3)",
            params![update_id, turn_id, serde_json::to_string(request_id)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn resolve_question_answers(
        &self,
        turn_id: i64,
        request_id: &crate::user_input::NativeRequestId,
        submitted: bool,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE incoming_updates SET status=CASE WHEN ?3=0 THEN 'undetermined' ELSE
             CASE (SELECT status FROM turns WHERE id=?1) WHEN 'running' THEN 'started'
             WHEN 'completed' THEN 'settled' ELSE 'undetermined' END END,updated_at=?4
             WHERE status='answering' AND instance_id=?5 AND update_id IN
             (SELECT update_id FROM question_answers WHERE turn_id=?1 AND request_id=?2)",
            params![
                turn_id,
                serde_json::to_string(request_id)?,
                submitted,
                now_string(),
                self.instance_id
            ],
        )?;
        Ok(())
    }

    pub fn mark_update_queued(&self, update_id: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let changed = conn.execute(
            "UPDATE incoming_updates SET status='queued',updated_at=?2
             WHERE update_id=?1 AND status='processing' AND instance_id=?3",
            params![update_id, now_string(), self.instance_id],
        )?;
        if changed != 1 {
            return Err(anyhow!("telegram update cannot be queued twice"));
        }
        Ok(())
    }

    pub fn link_update_turn(&self, update_id: i64, turn_id: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let changed = conn.execute(
            "UPDATE incoming_updates SET status='started',turn_id=?2,updated_at=?3
             WHERE update_id=?1 AND status='queued' AND instance_id=?4",
            params![update_id, turn_id, now_string(), self.instance_id],
        )?;
        if changed != 1 {
            return Err(anyhow!("telegram update cannot start another turn"));
        }
        Ok(())
    }

    /// Core M4: an instruction R3 hands back to this engine, proven never
    /// sent to the other engine's harness: queued again if a restart retained
    /// it meanwhile. True when it waits to be dispatched here.
    /// An instruction R3 hands back: its own id, or `cross:<event>` for the
    /// return of a cross-session event R3 imported (review r9).
    pub fn engine_flag_instruction_id(&self, carried: &str) -> Result<String> {
        let Some(event) = carried.strip_prefix("cross:") else {
            return Ok(carried.into());
        };
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(cross_instruction_on(&conn, event)?.map_or_else(|| carried.into(), |i| i.id))
    }

    pub fn engine_flag_instruction_requeue(&self, instruction: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE interaction_instructions SET phase='queued', doc=json_set(doc,'$.phase','queued')
             WHERE id=?1 AND phase='retained_unsent'",
            params![instruction],
        )?;
        Ok(conn
            .query_row(
                "SELECT phase FROM interaction_instructions WHERE id=?1",
                params![instruction],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .is_some_and(|p| p == "queued"))
    }

    /// The human of an instruction of this store.
    pub fn engine_flag_instruction_human(&self, instruction: &str) -> Result<Option<i64>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                "SELECT s.human_id FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id WHERE i.id=?1",
                params![instruction],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Core M4: a return from outside this engine (journaled for it while
    /// another engine owned the conversation, or carried back by R3) becomes
    /// this engine's own retained return. Keyed by its dedup: retained once.
    pub fn engine_flag_return_retain(
        &self,
        key: SessionKey,
        human: i64,
        dedup: &str,
        text: &str,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(ENGINE_FLAG_RETURNS)?;
        Ok(conn.execute(
            "INSERT OR IGNORE INTO engine_flag_returns(dedup,chat_id,thread_id,human_id,text,phase,updated_at)
             VALUES(?1,?2,?3,?4,?5,'retained',?6)",
            params![dedup, key.chat_id, key.thread_id, human, text, now_string()],
        )? == 1)
    }

    /// Core M5 (C3): the history blocks an R3 import prepared for this
    /// topic that no completed turn has carried yet, to give as this turn's
    /// native context; bound to the turn (consumed when that turn completes;
    /// a turn that fails or never reaches the harness leaves them for the
    /// next one, M5 review r3).
    pub fn engine_flag_history_attach(&self, key: SessionKey, turn: i64) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(ENGINE_FLAG_HISTORY)?;
        let blocks: Vec<String> = conn
            .prepare(
                "SELECT text FROM engine_flag_history WHERE chat_id=?1 AND thread_id=?2 AND state='pending'
                 ORDER BY rowid",
            )?
            .query_map(params![key.chat_id, key.thread_id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if blocks.is_empty() {
            return Ok(None);
        }
        conn.execute(
            "UPDATE engine_flag_history SET carried_turn=?3, updated_at=?4
             WHERE chat_id=?1 AND thread_id=?2 AND state='pending'",
            params![key.chat_id, key.thread_id, turn, now_string()],
        )?;
        Ok(Some(blocks.join("\n\n")))
    }

    /// Retained returns not yet handed to a turn, oldest first, after
    /// `after` (a rowid: the caller pages through all of them, so returns of
    /// conversations it cannot serve now never starve the others).
    pub fn engine_flag_returns_due(
        &self,
        after: i64,
        refuse_consultations: bool,
    ) -> Result<Vec<FlagReturnRow>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(ENGINE_FLAG_RETURNS)?;
        // A topic's durable Stop holds its retained returns (crosscheck 7c):
        // none is selected until the human resumes or releases it. A
        // consultation refused while requests across engines are off
        // (`refuse_consultations`) is selected anyway: it is refused before
        // any turn (rewrite entry), so the asking side is not kept waiting on
        // a stop of the consulted topic.
        let mut q = conn.prepare(&format!(
            "SELECT r.rowid,r.dedup,r.chat_id,r.thread_id,r.human_id,r.text FROM engine_flag_returns r WHERE r.phase='retained'
             AND r.rowid>?1
             AND (NOT EXISTS(SELECT 1 FROM sessions s WHERE s.chat_id=r.chat_id AND s.thread_id=r.thread_id AND {})
                  OR (?2 AND r.dedup LIKE 'obligation:%'))
             ORDER BY r.rowid LIMIT 16",
            stopping::FENCED
        ))?;
        let rows = q
            .query_map(params![after, refuse_consultations], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    SessionKey {
                        chat_id: r.get(2)?,
                        thread_id: r.get(3)?,
                    },
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Core rewrite entry: consultations from the new core (retained under
    /// `obligation:<id>`) whose turn here has ended. The turn is the one
    /// linked to the consultation when it was recorded
    /// (`engine_flag_return_turns`); a later turn that quotes the obligation
    /// is never read for it. The row is `submitted` (its turn completed) or
    /// `uncertain` (it failed past its submission point): an ended turn is
    /// answered either way, so the asking side never waits on a turn that is
    /// gone.
    pub fn engine_flag_obligation_answers(&self) -> Result<Vec<ObligationAnswer>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(ENGINE_FLAG_RETURNS)?;
        conn.execute_batch(ENGINE_FLAG_RETURN_TURNS)?;
        let mut q = conn.prepare(
            "SELECT r.dedup, t.id, t.status, t.assistant_text
             FROM engine_flag_returns r JOIN engine_flag_return_turns l ON l.dedup=r.dedup
             JOIN turns t ON t.id=l.turn
             WHERE r.phase IN ('submitted','uncertain') AND r.dedup LIKE 'obligation:%' AND t.status<>'running'
             ORDER BY r.rowid LIMIT 16",
        )?;
        let rows = q
            .query_map([], |r| {
                let dedup: String = r.get(0)?;
                Ok(ObligationAnswer {
                    obligation: dedup["obligation:".len()..].to_string(),
                    dedup,
                    turn: r.get(1)?,
                    status: r.get(2)?,
                    answer: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The consultation's answer is in the ledger: never emitted again
    /// (`submitted` or `uncertain` -> `answered`).
    pub fn engine_flag_return_answered(&self, dedup: &str) -> Result<bool> {
        self.engine_flag_return_move(dedup, ",submitted,uncertain,", "answered")
    }

    /// Moves a retained return, by its stable id (its dedup), to `to` when
    /// its phase is one of `from` (`,a,b,`). Phases: `retained` → `handing`
    /// (before the worker channel) → `queued` (in it, in memory) →
    /// `submitting` (durable, before the native write) → `submitted`;
    /// back to `retained` when known unsent, `uncertain` when possibly sent.
    /// A consultation (`obligation:<id>`) ends `answered`: from `retained`
    /// when refused before any turn, from `submitted` or `uncertain` once its
    /// turn's answer is in the ledger.
    pub fn engine_flag_return_move(&self, dedup: &str, from: &str, to: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.execute(
            "UPDATE engine_flag_returns SET phase=?3,updated_at=?4 WHERE dedup=?1 AND instr(?2,','||phase||',')>0",
            params![dedup, from, to, now_string()],
        )? == 1)
    }

    /// The worker's outcome of a return's turn: `submitted` after its
    /// submission point and a completed turn; `retained` (same id) when it
    /// never reached that point (a drop for Stop or a new admission epoch,
    /// or any earlier refusal) or the native input was proven unsubmitted;
    /// `uncertain` when the turn failed after the submission point.
    /// A consultation back in `retained` loses its turn link in the same
    /// transaction: that turn never carried it, and its next submission links
    /// its own turn.
    pub fn engine_flag_return_outcome(&self, dedup: &str, ok: bool, unsent: bool) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(ENGINE_FLAG_RETURN_TURNS)?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE engine_flag_returns SET phase=CASE WHEN phase IN ('handing','queued') OR ?3 THEN 'retained'
             WHEN ?2 THEN 'submitted' ELSE 'uncertain' END,updated_at=?4
             WHERE dedup=?1 AND phase IN ('handing','queued','submitting')",
            params![dedup, ok, unsent, now_string()],
        )?;
        tx.execute(
            "DELETE FROM engine_flag_return_turns WHERE dedup=?1
             AND EXISTS(SELECT 1 FROM engine_flag_returns WHERE dedup=?1 AND phase='retained')",
            params![dedup],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// A permanent refusal under `route`: the row waits, with its cause,
    /// until the topic's route changes.
    /// Phase, cause and route in one transaction: a failed write leaves the
    /// row retained, never refused without its cause.
    pub fn engine_flag_return_refuse(&self, dedup: &str, route: &str, cause: &str) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(ENGINE_FLAG_RETURN_REFUSALS)?;
        let tx = conn.transaction()?;
        if tx.execute(
            "UPDATE engine_flag_returns SET phase='refused',updated_at=?2 WHERE dedup=?1 AND phase='retained'",
            params![dedup, now_string()],
        )? == 1
        {
            tx.execute(
                "INSERT OR REPLACE INTO engine_flag_return_refusals VALUES(?1,?2,?3,?4)",
                params![dedup, route, cause, now_string()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Refused returns: (dedup, conversation, route refused under, cause).
    pub fn engine_flag_returns_refused(&self) -> Result<Vec<(String, SessionKey, String, String)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(ENGINE_FLAG_RETURNS)?;
        conn.execute_batch(ENGINE_FLAG_RETURN_REFUSALS)?;
        let rows = conn
            .prepare(
                "SELECT r.dedup,r.chat_id,r.thread_id,COALESCE(f.route,''),COALESCE(f.cause,'') FROM engine_flag_returns r
                 LEFT JOIN engine_flag_return_refusals f ON f.dedup=r.dedup WHERE r.phase='refused' ORDER BY r.rowid",
            )?
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    SessionKey {
                        chat_id: r.get(1)?,
                        thread_id: r.get(2)?,
                    },
                    r.get(3)?,
                    r.get(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// A retained return for a portable topic as an attributed local input
    /// of its route (the same instruction for the same return id, so a retry
    /// never makes a second one).
    pub(crate) fn engine_flag_return_instruction(
        &self,
        dedup: &str,
        key: SessionKey,
        human: i64,
        text: &str,
        route: crate::interaction::ForegroundAdmission<'_>,
    ) -> Result<crate::interaction::Instruction> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let epoch = stopping::admission_epoch_on(&tx, key)?;
        let session: i64 = tx.query_row(
            "SELECT id FROM sessions WHERE chat_id=?1 AND thread_id=?2",
            params![key.chat_id, key.thread_id],
            |r| r.get(0),
        )?;
        let source = crate::interaction::SourceInput {
            channel: FLAG_RETURN_CHANNEL.into(),
            event_id: format!("flag-return:{dedup}"),
            update_id: None,
            human_id: human,
            target_sessions: vec![session],
            origin: crate::interaction::ReturnRoute {
                chat_id: key.chat_id,
                thread_id: key.thread_id,
                message_id: None,
            },
            text: text.into(),
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
        };
        let (i, fresh) = interaction::admit_local_session_on(
            &tx,
            &source,
            key,
            crate::interaction::RequestRelation::New,
            &self.instance_id,
            Some(route),
            &epoch,
        )?;
        if fresh {
            let author = serde_json::json!({"kind":"attention_return","authorized_human":human,"flag_return":dedup});
            crate::interaction::portable_handoff_packet(&i, &author)?;
            tx.execute(
                "INSERT INTO interaction_session_authors VALUES(?1,?2)",
                params![i.input_id, author.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(i)
    }

    /// On start: a return that was only in the previous process's worker
    /// channel was never submitted (`retained` again, same id); one past its
    /// submission point may have reached the native session (`uncertain`,
    /// kept, never handed again). The uncertain ids.
    pub fn engine_flag_returns_recover(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(ENGINE_FLAG_RETURNS)?;
        let ids = conn
            .prepare(
                "SELECT dedup FROM engine_flag_returns WHERE phase='submitting' ORDER BY rowid",
            )?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        conn.execute(
            "UPDATE engine_flag_returns SET phase=CASE phase WHEN 'submitting' THEN 'uncertain' ELSE 'retained' END,
             updated_at=?1 WHERE phase IN ('handing','queued','submitting')",
            params![now_string()],
        )?;
        Ok(ids)
    }

    /// Core M4: the update went to the engine flag's ingress journal for the
    /// conversation's owning engine. It was never exposed to a native session
    /// here, so a restart does not mark it uncertain.
    pub fn mark_update_journaled(&self, update_id: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE incoming_updates SET status='journaled',updated_at=?2
             WHERE update_id=?1 AND status IN ('received','processing')",
            params![update_id, now_string()],
        )?;
        Ok(())
    }

    /// Core M4: this engine took the update from the engine flag's journal
    /// (it owns the conversation again, or the update was carried back from
    /// the other engine, which never ran it): it is dispatched here now.
    /// True when it runs now: it was journaled (never exposed here) or
    /// carried back by R3. An update that already ran here, or was exposed
    /// and became uncertain in a crash, does not run again (C4).
    /// The most recent Telegram update of a topic (its chat and sender, as
    /// Telegram gave them), for a command another engine received for it.
    pub fn latest_topic_update(&self, key: SessionKey) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                "SELECT payload_json FROM incoming_updates
                 WHERE update_id > 0
                   AND json_extract(payload_json,'$.message.chat.id') = ?1
                   AND COALESCE(json_extract(payload_json,'$.message.message_thread_id'),0) = ?2
                 ORDER BY update_id DESC LIMIT 1",
                params![key.chat_id, key.thread_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn take_journaled_update(&self, update: &crate::telegram::Update) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let payload = serde_json::to_string(update)?;
        let taken = tx.execute(
            "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
             VALUES(?1,?2,'processing',?3,?4)
             ON CONFLICT(update_id) DO UPDATE SET status='processing',instance_id=?3,updated_at=?4
             WHERE incoming_updates.status IN ('journaled','received')",
            params![update.update_id, payload, self.instance_id, now_string()],
        )? == 1;
        if taken {
            // Core M4: an update this engine takes from the ingress journal
            // (its own, or one another engine's entry received) is admitted
            // as the Telegram ingress admits one: its place in the ingress
            // order and the human's stop epoch at admission, which commands
            // such as /goal require. Kept if the ingress already wrote them.
            tx.execute(
                "INSERT OR IGNORE INTO original_ingress_order(channel,event_id,captured_at) VALUES('telegram',?1,?2)",
                params![update.update_id.to_string(), now_string()],
            )?;
            tx.execute("INSERT OR IGNORE INTO bot_state(key,value) SELECT ?,COALESCE(b.value,'initial') FROM (SELECT COALESCE((SELECT creator_user_id FROM sessions WHERE chat_id=COALESCE(json_extract(?,'$.message.chat.id'),json_extract(?,'$.callback_query.message.chat.id')) AND thread_id=COALESCE(json_extract(?,'$.message.message_thread_id'),json_extract(?,'$.callback_query.message.message_thread_id'),0)),COALESCE(json_extract(?,'$.message.from.id'),json_extract(?,'$.callback_query.from.id'))) AS human) s LEFT JOIN bot_state b ON b.key='stop_admission_epoch:'||s.human",params![format!("stop_input_epoch:{}",update.update_id),payload,payload,payload,payload,payload,payload])?;
        }
        tx.commit()?;
        Ok(taken)
    }

    /// Whether this update was taken before, whatever came of it.
    pub fn update_taken(&self, update_id: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM incoming_updates WHERE update_id=?1)",
            [update_id],
            |r| r.get(0),
        )?)
    }

    pub fn finish_update_dispatch(&self, update_id: i64, success: bool) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE incoming_updates SET status=?2,updated_at=?3
             WHERE update_id=?1 AND instance_id=?4 AND status='processing' AND NOT EXISTS(SELECT 1 FROM interaction_voice_inputs v WHERE v.update_id=?1 AND v.phase IN ('preparing','committed'))",
            params![
                update_id,
                if success { "handled" } else { "undetermined" },
                now_string(),
                self.instance_id
            ],
        )?;
        Ok(())
    }

    /// Save the active turn link before an input can cross the native transport.
    pub fn begin_update_steer(&self, update_id: i64, turn_id: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let changed = conn.execute(
            "UPDATE incoming_updates SET status='steering',turn_id=?2,updated_at=?3
             WHERE update_id=?1 AND status='processing' AND instance_id=?4",
            params![update_id, turn_id, now_string(), self.instance_id],
        )?;
        if changed != 1 {
            return Err(anyhow!("telegram input cannot attempt another steer"));
        }
        Ok(())
    }

    /// A definite rejection allows the same admitted input to enter the normal queue.
    pub fn reject_update_steer(&self, update_id: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let changed = conn.execute(
            "UPDATE incoming_updates SET status='processing',turn_id=NULL,updated_at=?2
             WHERE update_id=?1 AND status='steering' AND instance_id=?3",
            params![update_id, now_string(), self.instance_id],
        )?;
        if changed != 1 {
            return Err(anyhow!(
                "telegram steer is not available for queue fallback"
            ));
        }
        Ok(())
    }

    /// The turn may finish between acknowledgement and recording acceptance.
    pub fn accept_update_steer(&self, update_id: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let changed = conn.execute(
            "UPDATE incoming_updates SET status=CASE
               (SELECT status FROM turns WHERE id=incoming_updates.turn_id)
               WHEN 'running' THEN 'started' WHEN 'completed' THEN 'settled'
               ELSE 'undetermined' END,updated_at=?2
             WHERE update_id=?1 AND status='steering' AND instance_id=?3",
            params![update_id, now_string(), self.instance_id],
        )?;
        if changed != 1 {
            return Err(anyhow!("telegram steer cannot be accepted twice"));
        }
        Ok(())
    }

    pub fn mark_update_steer_undetermined(&self, update_id: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE incoming_updates SET status='undetermined',updated_at=?2
             WHERE update_id=?1 AND status='steering' AND instance_id=?3",
            params![update_id, now_string(), self.instance_id],
        )?;
        Ok(())
    }

    pub fn finish_update_turn(&self, update_id: i64, success: bool) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE incoming_updates SET status=?2,updated_at=?3
             WHERE update_id=?1 AND instance_id=?4 AND status IN ('queued','started')",
            params![
                update_id,
                if success { "settled" } else { "undetermined" },
                now_string(),
                self.instance_id
            ],
        )?;
        Ok(())
    }

    pub fn uncertain_update_ids(&self, user_id: i64, key: SessionKey) -> Result<Vec<i64>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query = conn.prepare(
            "SELECT update_id FROM incoming_updates WHERE status='undetermined'
             AND NOT EXISTS(SELECT 1 FROM native_input_receipts n WHERE n.update_id=incoming_updates.update_id)
             AND COALESCE(json_extract(payload_json,'$.message.from.id'),
                          json_extract(payload_json,'$.callback_query.from.id'))=?1
             AND COALESCE(json_extract(payload_json,'$.message.chat.id'),
                          json_extract(payload_json,'$.callback_query.message.chat.id'))=?2
             AND COALESCE(json_extract(payload_json,'$.message.message_thread_id'),
                          json_extract(payload_json,'$.callback_query.message.message_thread_id'),0)=?3
             ORDER BY update_id DESC LIMIT 20",
        )?;
        Ok(query
            .query_map(params![user_id, key.chat_id, key.thread_id], |row| {
                row.get(0)
            })?
            .collect::<rusqlite::Result<Vec<i64>>>()?)
    }

    pub fn native_writer_held(&self, key: SessionKey) -> Result<bool> {
        Ok(self.stop_fenced(key)? || self.maintenance_writer_held(key)?)
    }

    pub fn maintenance_writer_held(&self, key: SessionKey) -> Result<bool> {
        maintenance_writer_held_on(&self.conn.lock().expect("store mutex poisoned"), key)
    }

    pub fn bot_state_value(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(
            "SELECT value FROM bot_state WHERE key = ?1",
            params![key],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn take_bot_state(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(
            "DELETE FROM bot_state WHERE key=?1 RETURNING value",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    /// Store a value only when the key is absent; true for the one writer that stored it.
    pub(crate) fn claim_bot_state(&self, key: &str, value: &str) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.execute(
            "INSERT OR IGNORE INTO bot_state(key, value) VALUES (?1, ?2)",
            params![key, value],
        )? == 1)
    }

    /// What becomes of the automatic quota continuation of a refused original.
    pub(crate) fn quota_continuation(
        &self,
        cfg: &crate::interaction::InteractionConfig,
        id: &str,
        human: i64,
    ) -> Result<QuotaContinuation> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        routed_portable::quota_continuation_on(&conn, cfg, id, human, &self.instance_id)
    }

    pub fn save_bot_state(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO bot_state(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn save_command_activity(
        &self,
        key: SessionKey,
        operation: &str,
        phase: &str,
        started: i64,
    ) -> Result<()> {
        self.save_bot_state(&format!("command_activity:{}:{}",key.chat_id,key.thread_id),
            &serde_json::json!({"instance_id":self.instance_id,"operation":operation,"phase":phase,"started_at":started}).to_string())
    }

    pub fn clear_command_activity(&self, key: SessionKey, operation: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute("DELETE FROM bot_state WHERE key=?1 AND json_extract(value,'$.operation')=?2 AND json_extract(value,'$.instance_id')=?3",
            params![format!("command_activity:{}:{}",key.chat_id,key.thread_id),operation,self.instance_id])?;
        Ok(())
    }

    pub fn get_user(&self, tg_user_id: i64) -> Result<Option<UserRecord>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(
            "SELECT tg_user_id, role, allowed FROM users WHERE tg_user_id = ?1",
            params![tg_user_id],
            |row| {
                let role: String = row.get(1)?;
                Ok(UserRecord {
                    tg_user_id: row.get(0)?,
                    role: UserRole::try_from(role.as_str()).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            1,
                            rusqlite::types::Type::Text,
                            Box::new(io::Error::new(
                                io::ErrorKind::InvalidData,
                                error.to_string(),
                            )),
                        )
                    })?,
                    allowed: row.get::<_, i64>(2)? != 0,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn upsert_user(&self, tg_user_id: i64, role: UserRole, allowed: bool) -> Result<()> {
        let now = now_string();
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO users(tg_user_id, role, allowed, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(tg_user_id) DO UPDATE
             SET role = excluded.role, allowed = excluded.allowed, updated_at = excluded.updated_at",
            params![tg_user_id, role.as_str(), bool_to_i64(allowed), now],
        )?;
        Ok(())
    }

    pub fn ensure_session(
        &self,
        key: SessionKey,
        creator_user_id: i64,
        defaults: &SessionDefaults,
    ) -> Result<SessionRecord> {
        if let Some(existing) = self.get_session(key)? {
            return Ok(existing);
        }

        let now = now_string();
        let add_dirs = serde_json::to_string(&path_vec_to_strings(&defaults.add_dirs))?;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO sessions(
                chat_id, thread_id, session_title, codex_thread_id, force_fresh_thread, cwd, model, reasoning_effort, session_prompt, sandbox_mode, approval_policy,
                search_mode, add_dirs_json, creator_user_id, busy, last_assistant_text, created_at, updated_at
             ) VALUES (?1, ?2, NULL, NULL, 0, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0, NULL, ?12, ?12)",
            params![
                key.chat_id,
                key.thread_id,
                defaults.cwd.display().to_string(),
                defaults.model,
                defaults.reasoning_effort,
                defaults.session_prompt,
                defaults.sandbox_mode,
                defaults.approval_policy,
                defaults.search_mode.as_codex_value(),
                add_dirs,
                creator_user_id,
                now
            ],
        )?;
        // A topic first seen after the owner selected a new-topic harness
        // records it with its session, so the choice is frozen per topic.
        if let Some(policy) = self.new_topic_policy.get() {
            new_topic_harness::record_on(
                &tx,
                policy,
                key,
                creator_user_id,
                tx.last_insert_rowid(),
            )?;
        }
        tx.commit()?;
        drop(conn);
        self.get_session(key)?
            .ok_or_else(|| anyhow!("failed to reload newly created session"))
    }

    /// The identity under which the general's duties are recorded: the native
    /// session of the old engine it has or had, or empty when it never had
    /// one (it began on the new core). Its owner is checked here.
    pub(crate) fn general_identity(&self, key: SessionKey, human: i64) -> Result<String> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(presentation::entry_on(&conn, human, key)?.1)
    }

    /// Exact owner/native binding for owner-local lifecycle operations.
    pub fn validate_owned_binding(&self, key: SessionKey, human: i64, native: &str) -> Result<()> {
        use crate::execution::Harness;
        anyhow::ensure!(
            self.execution_binding(key, human)?
                .is_some_and(|binding| binding.matches(Harness::Codex, native)),
            "Selected session owner or native binding changed"
        );
        Ok(())
    }

    pub fn get_session(&self, key: SessionKey) -> Result<Option<SessionRecord>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(
            "SELECT id, chat_id, thread_id, session_title, codex_thread_id, force_fresh_thread, cwd, model, reasoning_effort, session_prompt, sandbox_mode, approval_policy,
                    search_mode, add_dirs_json, creator_user_id, busy, last_assistant_text, updated_at, service_tier, collaboration_mode
             FROM sessions
             WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id],
            map_session,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_chat_sessions(&self, chat_id: i64) -> Result<Vec<SessionRecord>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, chat_id, thread_id, session_title, codex_thread_id, force_fresh_thread, cwd, model, reasoning_effort, session_prompt, sandbox_mode, approval_policy,
                    search_mode, add_dirs_json, creator_user_id, busy, last_assistant_text, updated_at, service_tier, collaboration_mode
             FROM sessions
             WHERE chat_id = ?1
             ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![chat_id], map_session)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// A person ordered this running turn to stop, whatever its harness then
    /// reports. A coordinated Stop leaves its own `stopped_turn` receipt.
    /// A turn that already ended keeps its own result.
    pub(crate) fn mark_person_stopped(&self, turn: i64) -> Result<()> {
        mark_person_stopped_on(&self.conn.lock().expect("store mutex poisoned"), turn)
    }

    /// Whether the harness confirmed a native interruption of a local turn:
    /// a cancelled turn, or a routed instruction or Claude-served general
    /// original whose native interrupt was confirmed. Ending only Gateway's
    /// collector is not a native stop.
    pub fn stop_order_native_confirmed(&self, turn: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns WHERE id=?1 AND status='cancelled')
                 OR EXISTS(SELECT 1 FROM interaction_instructions
                     WHERE json_extract(doc,'$.local_turn')=?1
                       AND json_extract(doc,'$.native_interrupt_confirmed')=1)
                 OR EXISTS(SELECT 1 FROM conversation_inputs WHERE local_turn=?1
                       AND json_extract(doc,'$.native_interrupt_confirmed')=1)",
            [turn],
            |row| row.get(0),
        )
        .map_err(Into::into)
    }

    pub fn delete_session(&self, key: SessionKey) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM sessions WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id],
        )?;
        tx.execute(
            "DELETE FROM bot_state WHERE key=?1",
            params![format!(
                "session_title_owner:{}:{}",
                key.chat_id, key.thread_id
            )],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_session_busy(&self, key: SessionKey, busy: bool) -> Result<()> {
        self.update_session_field(
            key,
            "UPDATE sessions SET busy = ?3, updated_at = ?4 WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id, bool_to_i64(busy), now_string()],
        )
    }

    pub fn set_session_codex_thread(&self, key: SessionKey, codex_thread_id: &str) -> Result<()> {
        self.update_session_field(
            key,
            "UPDATE sessions SET codex_thread_id = ?3, force_fresh_thread = 0, updated_at = ?4 WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id, codex_thread_id, now_string()],
        )
    }

    pub fn set_session_title(&self, key: SessionKey, session_title: Option<&str>) -> Result<()> {
        self.update_session_field(
            key,
            "UPDATE sessions SET session_title = ?3, updated_at = ?4 WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id, session_title, now_string()],
        )
    }

    pub fn explicit_session_title(&self, key: SessionKey) -> Result<Option<String>> {
        self.bot_state_value(&format!(
            "session_title_owner:{}:{}",
            key.chat_id, key.thread_id
        ))
    }

    pub fn set_explicit_session_title(&self, key: SessionKey, title: &str) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE sessions SET session_title=?3, updated_at=?4 WHERE chat_id=?1 AND thread_id=?2",
            params![key.chat_id, key.thread_id, title, now_string()],
        )?;
        if changed != 1 {
            return Err(anyhow!("session not found"));
        }
        tx.execute(
            "INSERT INTO bot_state(key,value) VALUES (?1,?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![
                format!("session_title_owner:{}:{}", key.chat_id, key.thread_id),
                title
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn session_creator(&self, key: SessionKey) -> Result<i64> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT creator_user_id FROM sessions WHERE chat_id=?1 AND thread_id=?2",
            params![key.chat_id, key.thread_id],
            |row| row.get(0),
        )?)
    }

    pub fn apply_session_template(&self, key: SessionKey, template: &SessionRecord) -> Result<()> {
        self.apply_template(key, template, None, None, None)
    }
    pub fn apply_empty_session_template(
        &self,
        key: SessionKey,
        template: &SessionRecord,
        human: i64,
    ) -> Result<()> {
        self.apply_template(key, template, Some(human), None, None)
    }
    pub(crate) fn apply_new_topic_folder_template(
        &self,
        key: SessionKey,
        template: &SessionRecord,
        human: i64,
        folder: &Path,
        expected_cwd: &Path,
        creation: Option<&str>,
    ) -> Result<()> {
        anyhow::ensure!(
            template.cwd.starts_with(folder),
            "Destination directory must be inside its topic workspace"
        );
        self.apply_template(
            key,
            template,
            Some(human),
            Some((folder, expected_cwd)),
            creation,
        )
    }

    /// Whether `path` is, or lies under, a folder reserved by any conversation.
    pub(crate) fn inside_claimed_topic_folder(&self, path: &Path) -> Result<bool> {
        let canonical = path.canonicalize().ok();
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut statement =
            conn.prepare("SELECT topic_folder FROM sessions WHERE topic_folder IS NOT NULL")?;
        let folders = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(folders.iter().map(Path::new).any(|folder| {
            path.starts_with(folder)
                || canonical
                    .as_deref()
                    .is_some_and(|path| path.starts_with(folder))
        }))
    }

    pub(crate) fn topic_folder(&self, key: SessionKey, human: i64) -> Result<Option<PathBuf>> {
        Ok(self.topic_folder_claim(key, human)?.map(|(path, _)| path))
    }

    pub(crate) fn topic_folder_claim(
        &self,
        key: SessionKey,
        human: i64,
    ) -> Result<Option<(PathBuf, String)>> {
        self.topic_folder_claim_for(key, human, None)
    }

    pub(crate) fn topic_folder_claim_for(
        &self,
        key: SessionKey,
        human: i64,
        existing_session: Option<i64>,
    ) -> Result<Option<(PathBuf, String)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        if let Some(id) = existing_session {
            validate_workspace_adoption_on(&conn, key, human, id)?;
        }
        conn.query_row(
            "SELECT s.topic_folder, s.topic_folder_claim FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
             WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3
               AND s.topic_folder_owner=?3 AND u.allowed=1 AND s.topic_folder_claim IS NOT NULL AND (?4 IS NULL OR s.id=?4)",
            params![key.chat_id,key.thread_id,human,existing_session], |row| Ok((PathBuf::from(row.get::<_, String>(0)?), row.get(1)?)),
        ).optional().map_err(Into::into)
    }

    pub(crate) fn reserve_topic_folder(
        &self,
        key: SessionKey,
        human: i64,
        folder: &Path,
        existing_session: Option<i64>,
    ) -> Result<String> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        anyhow::ensure!(
            !stopping::fenced_on(&tx, key)? && !maintenance_writer_held_on(&tx, key)?,
            "Topic is held"
        );
        if let Some(id) = existing_session {
            validate_workspace_adoption_on(&tx, key, human, id)?;
        }
        let folder = folder.to_str().context("Topic folder is not UTF-8")?;
        let claim = uuid::Uuid::now_v7().to_string();
        // Initial allocation needs a pristine topic. Exact owner adoption only
        // attaches the folder and leaves an existing execution intact.
        let changed = tx.execute(
            "UPDATE sessions SET topic_folder=?1, topic_folder_owner=?4, topic_folder_claim=?5
             WHERE chat_id=?2 AND thread_id=?3 AND creator_user_id=?4
             AND ((?6 IS NULL AND busy=0 AND codex_thread_id IS NULL
                   AND NOT EXISTS(SELECT 1 FROM turns WHERE session_id=sessions.id))
               OR id=?6)
             AND EXISTS(SELECT 1 FROM users WHERE tg_user_id=?4 AND allowed=1)
             AND topic_folder IS NULL",
            params![
                folder,
                key.chat_id,
                key.thread_id,
                human,
                claim,
                existing_session
            ],
        )?;
        anyhow::ensure!(changed == 1, "Topic folder owner or selection changed");
        tx.commit()?;
        Ok(claim)
    }

    fn apply_template(
        &self,
        key: SessionKey,
        template: &SessionRecord,
        empty_owner: Option<i64>,
        folder: Option<(&Path, &Path)>,
        creation: Option<&str>,
    ) -> Result<()> {
        let add_dirs = serde_json::to_string(&path_vec_to_strings(&template.add_dirs))?;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let workspace = folder
            .map(|(path, _)| path.to_str().context("Topic folder is not UTF-8"))
            .transpose()?;
        let expected_cwd = folder
            .map(|(_, path)| path.to_str().context("Topic directory is not UTF-8"))
            .transpose()?;
        let changed=tx.execute(
            "UPDATE sessions
             SET session_title = ?3,
                 codex_thread_id = ?4,
                 force_fresh_thread = ?5,
                 cwd = ?6,
                 model = ?7,
                 reasoning_effort = ?8,
                 session_prompt = ?9,
                 sandbox_mode = ?10,
                 approval_policy = ?11,
                 search_mode = ?12,
                 add_dirs_json = ?13,
                 service_tier = ?14,
                 collaboration_mode = ?15,
                 updated_at = ?16
             WHERE chat_id = ?1 AND thread_id = ?2
               AND (?18 IS NULL OR (topic_folder=?18 AND topic_folder_owner=?17 AND cwd=?19))
               AND (?17 IS NULL OR (creator_user_id=?17 AND EXISTS(SELECT 1 FROM users u WHERE u.tg_user_id=?17 AND u.allowed=1) AND busy=0 AND codex_thread_id IS NULL
                 AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.session_id=sessions.id)
                 AND NOT EXISTS(SELECT 1 FROM incoming_updates i WHERE COALESCE(json_extract(i.payload_json,'$.message.chat.id'),json_extract(i.payload_json,'$.callback_query.message.chat.id'))=sessions.chat_id AND COALESCE(json_extract(i.payload_json,'$.message.message_thread_id'),json_extract(i.payload_json,'$.callback_query.message.message_thread_id'),0)=sessions.thread_id AND COALESCE(json_extract(i.payload_json,'$.message.from.id'),json_extract(i.payload_json,'$.callback_query.from.id'))=?17 AND (?18 IS NULL OR (i.status NOT IN ('received','retained_creation','rollout_held') AND i.topic_creation_control=0)))))",
            params![
                key.chat_id,
                key.thread_id,
                template.session_title,
                template.codex_thread_id,
                bool_to_i64(template.force_fresh_thread),
                template.cwd.display().to_string(),
                template.model,
                template.reasoning_effort,
                template.session_prompt,
                template.sandbox_mode,
                template.approval_policy,
                template.search_mode.as_codex_value(),
                add_dirs,
                template.service_tier.as_deref(),
                template.collaboration_mode.map(CollaborationMode::as_str),
                now_string(),
                empty_owner,
                workspace,
                expected_cwd,
            ],
        )?;
        if changed == 0 {
            return Err(anyhow!(
                "Destination template precondition failed; existing conversation preserved"
            ));
        }
        if empty_owner.is_some() {
            let owner_key = format!("session_title_owner:{}:{}", key.chat_id, key.thread_id);
            if let Some(title) = template
                .session_title
                .as_deref()
                .filter(|t| !t.trim().is_empty())
            {
                tx.execute("INSERT INTO bot_state(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![owner_key,title])?;
            } else {
                tx.execute("DELETE FROM bot_state WHERE key=?", [owner_key])?;
            }
        }
        if let Some(id) = creation {
            self.finish_direct_topic_on(&tx, id, key, empty_owner.context("Missing topic owner")?)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn clear_session_conversation(&self, key: SessionKey) -> Result<()> {
        anyhow::ensure!(
            self.clear_session_conversation_for(key, None)?,
            "Session not found for conversation reset"
        );
        Ok(())
    }

    pub fn clear_idle_portable_conversation(&self, key: SessionKey, human: i64) -> Result<bool> {
        self.clear_session_conversation_for(key, Some(human))
    }

    fn clear_session_conversation_for(&self, key: SessionKey, owner: Option<i64>) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if owner.is_some()
            && (stopping::fenced_on(&tx, key)? || maintenance_writer_held_on(&tx, key)?)
        {
            return Ok(false);
        }
        let changed = tx.execute(
            "UPDATE sessions
             SET codex_thread_id = NULL, force_fresh_thread = 1, busy = 0, last_assistant_text = NULL, updated_at = ?3
             WHERE chat_id = ?1 AND thread_id = ?2
               AND (?4 IS NULL OR (creator_user_id = ?4 AND busy = 0
                 AND EXISTS(SELECT 1 FROM users WHERE tg_user_id=?4 AND allowed=1)
                 AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.session_id=sessions.id AND t.status='running')))",
            params![key.chat_id, key.thread_id, now_string(), owner],
        )?;
        if changed == 1 {
            session_requests::withdraw_local_requests_on(&tx, key)?;
        }
        tx.commit()?;
        Ok(changed == 1)
    }

    pub(crate) fn set_owned_topic_cwd(
        &self,
        key: SessionKey,
        human: i64,
        session: i64,
        cwd: &Path,
    ) -> Result<()> {
        let cwd = cwd.to_str().context("Topic directory is not UTF-8")?;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        validate_workspace_adoption_on(&tx, key, human, session)?;
        ensure_cwd_unshared_on(&tx, key, Path::new(cwd))?;
        anyhow::ensure!(
            tx.execute(
                "UPDATE sessions SET cwd=?2, updated_at=?3 WHERE id=?1",
                params![session, cwd, now_string()],
            )? == 1,
            "Topic session changed"
        );
        tx.commit()?;
        Ok(())
    }

    pub fn set_session_cwd(&self, key: SessionKey, cwd: &Path) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        ensure_cwd_unshared_on(&conn, key, cwd)?;
        let changed = conn.execute(
            "UPDATE sessions SET cwd = ?3, updated_at = ?4 WHERE chat_id = ?1 AND thread_id = ?2",
            params![
                key.chat_id,
                key.thread_id,
                cwd.display().to_string(),
                now_string()
            ],
        )?;
        anyhow::ensure!(
            changed == 1,
            "session not found for chat_id={} thread_id={}",
            key.chat_id,
            key.thread_id
        );
        Ok(())
    }

    pub fn set_session_model(&self, key: SessionKey, model: Option<&str>) -> Result<()> {
        self.update_session_field(
            key,
            "UPDATE sessions SET model = ?3, updated_at = ?4 WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id, model, now_string()],
        )
    }

    pub fn record_native_model(
        &self,
        key: SessionKey,
        human: i64,
        native: &str,
        model: &str,
        effort: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let changed = conn.execute(
            "UPDATE sessions SET model=?5, reasoning_effort=?6, updated_at=?7
             WHERE chat_id=?1 AND thread_id=?2 AND creator_user_id=?3
             AND codex_thread_id=?4 AND force_fresh_thread=0
             AND EXISTS(SELECT 1 FROM users WHERE tg_user_id=?3 AND allowed=1)",
            params![
                key.chat_id,
                key.thread_id,
                human,
                native,
                model,
                effort,
                now_string()
            ],
        )?;
        if changed != 1 {
            anyhow::bail!("Native model observation no longer matches the owned session");
        }
        Ok(())
    }

    pub fn set_session_reasoning_effort(
        &self,
        key: SessionKey,
        reasoning_effort: Option<&str>,
    ) -> Result<()> {
        self.update_session_field(
            key,
            "UPDATE sessions SET reasoning_effort = ?3, updated_at = ?4 WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id, reasoning_effort, now_string()],
        )
    }

    /// Owner-selected model and effort for the next turns of one harness.
    /// A selection made for another harness is never applied.
    pub fn set_harness_selection(
        &self,
        key: SessionKey,
        harness: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<()> {
        let model_explicit = model.is_some();
        let (model, effort) = (model.map(str::to_owned), effort.map(str::to_owned));
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let previous: Option<(Option<String>, Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT selection_harness, selection_model, selection_effort FROM sessions
                 WHERE chat_id=?1 AND thread_id=?2",
                params![key.chat_id, key.thread_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((previous_harness, previous_model, previous_effort)) = previous else {
            anyhow::bail!(
                "session not found for chat_id={} thread_id={}",
                key.chat_id,
                key.thread_id
            );
        };
        let same = previous_harness.as_deref() == Some(harness);
        let model = model.or(same.then_some(previous_model).flatten());
        let effort = effort.or(same.then_some(previous_effort).flatten());
        if harness == "claude" && model_explicit {
            tx.execute(
                "DELETE FROM claude_model_activations WHERE session_id=(
                SELECT id FROM sessions WHERE chat_id=?1 AND thread_id=?2)",
                params![key.chat_id, key.thread_id],
            )?;
        }
        let selected = model.is_some() || effort.is_some();
        tx.execute(
            "UPDATE sessions SET selection_harness=?3, selection_model=?4, selection_effort=?5, updated_at=?6
             WHERE chat_id=?1 AND thread_id=?2",
            params![
                key.chat_id,
                key.thread_id,
                selected.then_some(harness),
                model,
                effort,
                now_string()
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Clear one part of the selection; `model` true clears the model, false the effort.
    pub fn clear_harness_selection(
        &self,
        key: SessionKey,
        harness: &str,
        model: bool,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let column = if model {
            "selection_model"
        } else {
            "selection_effort"
        };
        tx.execute(
            &format!(
                "UPDATE sessions SET {column}=NULL, updated_at=?4 WHERE chat_id=?1 AND thread_id=?2 AND selection_harness=?3"
            ),
            params![key.chat_id, key.thread_id, harness, now_string()],
        )?;
        tx.execute(
            "UPDATE sessions SET selection_harness=NULL WHERE chat_id=?1 AND thread_id=?2
             AND selection_model IS NULL AND selection_effort IS NULL",
            params![key.chat_id, key.thread_id],
        )?;
        if harness == "claude" && model {
            tx.execute(
                "DELETE FROM claude_model_activations WHERE session_id=(
                SELECT id FROM sessions WHERE chat_id=?1 AND thread_id=?2)",
                params![key.chat_id, key.thread_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// `(model, effort)` selected for this harness, if any.
    pub fn harness_selection(
        &self,
        key: SessionKey,
        harness: &str,
    ) -> Result<(Option<String>, Option<String>)> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                "SELECT selection_model, selection_effort FROM sessions
                 WHERE chat_id=?1 AND thread_id=?2 AND selection_harness=?3",
                params![key.chat_id, key.thread_id, harness],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .unwrap_or((None, None)))
    }

    /// The model reported by the native reply of this session's latest turn that has one.
    pub fn last_native_model(&self, session_id: i64) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                "SELECT native_model FROM turns WHERE session_id=?1 AND native_model IS NOT NULL
                 ORDER BY id DESC LIMIT 1",
                params![session_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// The Claude native session this topic's current conversation continues.
    pub fn latest_claude_native_session(&self, session_id: i64) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                "SELECT t.native_thread_id FROM turns t WHERE t.session_id=?1
                 AND t.execution_harness='claude' AND t.native_thread_id IS NOT NULL
                 AND (t.execution_generation IS NULL OR t.execution_generation=
                   (SELECT generation FROM conversation_entry_generations WHERE session_id=t.session_id))
                 ORDER BY t.id DESC LIMIT 1",
                params![session_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn set_session_service_tier(
        &self,
        key: SessionKey,
        service_tier: Option<&str>,
    ) -> Result<()> {
        self.update_session_field(
            key,
            "UPDATE sessions SET service_tier = ?3, updated_at = ?4 WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id, service_tier, now_string()],
        )
    }

    pub fn set_session_collaboration_mode(
        &self,
        key: SessionKey,
        mode: CollaborationMode,
    ) -> Result<()> {
        self.update_session_field(
            key,
            "UPDATE sessions SET collaboration_mode = ?3, updated_at = ?4 WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id, mode.as_str(), now_string()],
        )
    }

    pub fn record_question_message(
        &self,
        key: SessionKey,
        message_id: i64,
        turn_id: i64,
        correlation: &serde_json::Value,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO question_messages(chat_id, thread_id, message_id, turn_id, correlation_json) VALUES (?1,?2,?3,?4,?5)",
            params![key.chat_id, key.thread_id, message_id, turn_id, correlation.to_string()],
        )?;
        Ok(())
    }

    pub fn is_question_message(&self, key: SessionKey, message_id: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT 1 FROM question_messages WHERE chat_id=?1 AND thread_id=?2 AND message_id=?3",
            params![key.chat_id, key.thread_id, message_id], |_| Ok(true),
        ).optional()?.unwrap_or(false))
    }

    pub fn set_session_prompt(&self, key: SessionKey, session_prompt: Option<&str>) -> Result<()> {
        self.update_session_field(
            key,
            "UPDATE sessions SET session_prompt = ?3, updated_at = ?4 WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id, session_prompt, now_string()],
        )
    }

    pub fn set_session_approval(&self, key: SessionKey, approval: &str) -> Result<()> {
        self.update_session_field(
            key,
            "UPDATE sessions SET approval_policy = ?3, updated_at = ?4 WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id, approval, now_string()],
        )
    }

    pub fn set_session_sandbox(&self, key: SessionKey, sandbox: &str) -> Result<()> {
        self.update_session_field(
            key,
            "UPDATE sessions SET sandbox_mode = ?3, updated_at = ?4 WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id, sandbox, now_string()],
        )
    }

    pub fn set_session_search_mode(&self, key: SessionKey, mode: SearchMode) -> Result<()> {
        self.update_session_field(
            key,
            "UPDATE sessions SET search_mode = ?3, updated_at = ?4 WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id, mode.as_codex_value(), now_string()],
        )
    }

    pub fn add_session_dir(&self, key: SessionKey, path: &Path) -> Result<Vec<PathBuf>> {
        let mut session = self
            .get_session(key)?
            .ok_or_else(|| anyhow!("session not found"))?;
        if !session.add_dirs.iter().any(|existing| existing == path) {
            session.add_dirs.push(path.to_path_buf());
        }
        let json = serde_json::to_string(&path_vec_to_strings(&session.add_dirs))?;
        self.update_session_field(
            key,
            "UPDATE sessions SET add_dirs_json = ?3, updated_at = ?4 WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id, json, now_string()],
        )?;
        Ok(session.add_dirs)
    }

    /// Controller leases can act only in the current owned live execution.
    pub fn controller_native_turn(
        &self,
        local: i64,
        key: SessionKey,
        human: i64,
    ) -> Result<String> {
        self.controller_execution(local, key, human)?
            .native_session
            .context("Controller execution has no native session")
    }

    pub fn record_turn_native_thread(&self, turn_id: i64, thread: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let changed=conn.execute("UPDATE turns SET native_thread_id=?2 WHERE id=?1 AND (native_thread_id IS NULL OR native_thread_id=?2)",params![turn_id,thread])?;
        if changed != 1 {
            anyhow::bail!("turn native history binding conflict");
        }
        Ok(())
    }

    /// Durable outgoing correlation. Store only confirmed, completed message text.
    pub fn record_handoff_message(
        &self,
        key: SessionKey,
        turn_id: i64,
        message_id: i64,
        text: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute("INSERT INTO handoff_messages(chat_id,thread_id,message_id,turn_id,text) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(chat_id,thread_id,message_id) DO UPDATE SET text=excluded.text WHERE turn_id=excluded.turn_id", params![key.chat_id,key.thread_id,message_id,turn_id,text])?;
        Ok(())
    }

    /// A quoted message is a verified local boundary, never a text-similarity guess.
    pub fn reply_handoff_context(&self, key: SessionKey, message_id: i64) -> Result<Vec<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let session_id: i64 = conn.query_row(
            "SELECT id FROM sessions WHERE chat_id=?1 AND thread_id=?2",
            params![key.chat_id, key.thread_id],
            |r| r.get(0),
        )?;
        let outgoing: Option<(i64,String)> = conn.query_row("SELECT turn_id,text FROM handoff_messages WHERE chat_id=?1 AND thread_id=?2 AND message_id=?3", params![key.chat_id,key.thread_id,message_id], |r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let (boundary, quote, assistant_quote) = if let Some((turn, text)) = outgoing {
            (turn, text, true)
        } else {
            let incoming: Option<(i64,String)> = conn.query_row("SELECT u.turn_id,COALESCE(json_extract(u.payload_json,'$.message.text'),json_extract(u.payload_json,'$.message.caption')) FROM incoming_updates u JOIN turns t ON t.id=u.turn_id WHERE t.session_id=?1 AND json_extract(u.payload_json,'$.message.chat.id')=?2 AND COALESCE(json_extract(u.payload_json,'$.message.message_thread_id'),0)=?3 AND json_extract(u.payload_json,'$.message.message_id')=?4 AND u.status IN ('settled') AND t.status='completed' ORDER BY u.update_id DESC LIMIT 1", params![session_id,key.chat_id,key.thread_id,message_id], |r|Ok((r.get(0)?,r.get(1)?))).optional()?;
            let (turn,text) = incoming.ok_or_else(|| anyhow!("Quoted message has no verified completed source boundary. Reply to a completed human message, or a new completed bot message; old bot messages cannot be mapped safely."))?;
            (turn, text, false)
        };
        let native: String=conn.query_row("SELECT native_thread_id FROM turns WHERE id=?1 AND session_id=?2 AND status='completed'",params![boundary,session_id],|r|r.get(0)).context("quoted turn has no verified native history binding")?;
        let mut statement = conn.prepare("SELECT id,prompt,assistant_text FROM turns WHERE session_id=?1 AND id<?2 AND native_thread_id=?3 AND status='completed' ORDER BY id DESC LIMIT 120")?;
        let rows = statement.query_map(params![session_id, boundary, native], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?;
        let mut history = Vec::new();
        let mut budget = 96_000usize;
        for row in rows {
            let (id, human, assistant) = row?;
            let entry = format!(
                "[Source turn {id}]\nHuman: {}\nAssistant: {}",
                human.chars().take(4000).collect::<String>(),
                assistant
                    .unwrap_or_default()
                    .chars()
                    .take(4000)
                    .collect::<String>()
            );
            if entry.len() > budget {
                break;
            }
            budget -= entry.len();
            history.push(entry);
        }
        history.reverse();
        // Boundary turn output is deliberately excluded: it may postdate the quote.
        if assistant_quote {
            let prompt: String = conn.query_row(
                "SELECT prompt FROM turns WHERE id=?1 AND session_id=?2 AND status='completed'",
                params![boundary, session_id],
                |r| r.get(0),
            )?;
            history.push(format!(
                "[Boundary turn {boundary}]\nHuman: {}",
                prompt.chars().take(4000).collect::<String>()
            ));
        }
        history.push(format!(
            "[Quoted message {message_id}; source turn {boundary}]\n{}: {}",
            if assistant_quote {
                "Assistant"
            } else {
                "Human"
            },
            quote.chars().take(12_000).collect::<String>()
        ));
        Ok(history)
    }

    #[cfg(test)]
    pub fn record_turn_started(&self, session_id: i64, request: &TurnRequest) -> Result<i64> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let id = record_turn_started_on(&tx, session_id, request, None)?;
        tx.commit()?;
        Ok(id)
    }
    /// Restore local collection only after observing the selected native writer.
    /// This changes no goal, ingress acceptance or immutable instruction binding.
    pub fn record_collector_attachment(
        &self,
        local: i64,
        key: SessionKey,
        human: i64,
        native: &str,
        physical: &str,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let updated=tx.execute("UPDATE turns SET status='running',completed_at=NULL
            WHERE id=?1 AND from_user_id=?2 AND execution_harness='codex' AND native_thread_id=?3 AND status IN ('running','failed')
            AND session_id IN (SELECT s.id FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
              JOIN conversation_entry_generations g ON g.session_id=s.id
              WHERE s.chat_id=?4 AND s.thread_id=?5 AND s.creator_user_id=?2 AND u.allowed=1
              AND s.codex_thread_id=?3 AND s.force_fresh_thread=0
              AND (turns.execution_generation IS NULL OR turns.execution_generation=g.generation))",params![local,human,native,key.chat_id,key.thread_id])?;
        if updated != 1 {
            anyhow::bail!("Collector execution or owner binding changed");
        }
        execution::pin_codex_turn_on(&tx, local)?;
        let human_publication =
            workflows::native_transfer_collection_on(&tx, local, human, key, native, physical)?;
        let mut receipt = serde_json::json!({"native_thread":native,"native_turn":physical,"observed_at":now_string()});
        if let Some(human) = human_publication {
            receipt["native_return_human"] = serde_json::json!(human);
        }
        tx.execute("INSERT INTO bot_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![format!("collector_attachment:{local}"),serde_json::to_string(&receipt)?])?;
        tx.commit()?;
        Ok(())
    }
    pub fn record_turn_started_mode(
        &self,
        session_id: i64,
        request: &TurnRequest,
        root: Option<&str>,
        flag_return: Option<&str>,
    ) -> Result<i64> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let id = record_turn_started_on(&tx, session_id, request, root)?;
        if let Some(dedup) = flag_return {
            link_flag_return_on(&tx, dedup, id)?;
        }
        tx.execute(
            "UPDATE sessions SET busy=1,updated_at=?2 WHERE id=?1",
            params![session_id, now_string()],
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn record_turn_finished(
        &self,
        turn_id: i64,
        status: &str,
        assistant_text: Option<&str>,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        self.record_turn_finished_on(&tx, turn_id, status, assistant_text)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn record_collected_codex_finish(
        &self,
        local: i64,
        text: &str,
        physical: Option<&str>,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        self.record_turn_finished_on(&tx, local, "completed", Some(text))?;
        if let Some(physical) = physical {
            native_recovery::complete_live_collection_on(&tx, local, physical)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn record_turn_finished_on(
        &self,
        conn: &Connection,
        turn_id: i64,
        status: &str,
        assistant_text: Option<&str>,
    ) -> Result<()> {
        let now = now_string();
        conn.execute(
            "UPDATE turns
             SET status = ?2, assistant_text = COALESCE(?3, assistant_text), completed_at = ?4
             WHERE id = ?1",
            params![turn_id, status, assistant_text, now],
        )?;
        if status == "failed" {
            turn_failure_guard::retain_missing_failure_evidence_on(conn, turn_id)?;
        }
        if status != "completed" {
            topic_publications::handoff_turn_failed_on(conn, turn_id)?;
        } else {
            // C3: a history block is consumed only when the turn it was
            // attached to completes (evidence of receipt, M5 review r3).
            conn.execute(
                "UPDATE engine_flag_history SET state='consumed', consumed_turn=?1, updated_at=?2
                 WHERE state='pending' AND carried_turn=?1",
                params![turn_id, now],
            )?;
        }
        // An acknowledged steer shares this turn's outcome. Unacknowledged attempts
        // remain uncertain even if the original turn completes successfully.
        conn.execute(
            "UPDATE incoming_updates SET status='undetermined',updated_at=?2 WHERE turn_id=?1 AND status='answering' AND instance_id=?3",
            params![turn_id,now,self.instance_id],
        )?;
        conn.execute(
            "UPDATE incoming_updates SET status=?2,updated_at=?3
             WHERE turn_id=?1 AND status='started' AND instance_id=?4",
            params![
                turn_id,
                if status == "completed" {
                    "settled"
                } else {
                    "undetermined"
                },
                now,
                self.instance_id
            ],
        )?;
        if status == "completed" {
            native_recovery::settle_attached_original_on(conn, turn_id, &now)?;
        }
        Ok(())
    }

    pub fn retry_request_for_turn(
        &self,
        turn_id: i64,
        session_key: SessionKey,
        from_user_id: i64,
    ) -> Result<Option<TurnRequest>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let row = conn
            .query_row(
                "SELECT t.prompt, t.review_json, t.status
                 FROM turns t
                 JOIN sessions s ON s.id = t.session_id
                 WHERE t.id = ?1 AND s.chat_id = ?2 AND s.thread_id = ?3
                   AND t.execution_harness='codex'",
                params![turn_id, session_key.chat_id, session_key.thread_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((prompt, review_json, status)) = row else {
            return Ok(None);
        };
        if !matches!(status.as_str(), "failed" | "cancelled") {
            return Ok(None);
        }
        let review_mode: Option<ReviewRequest> = match review_json {
            Some(review_json) => serde_json::from_str(&review_json)
                .with_context(|| format!("failed to parse review request for turn {turn_id}"))?,
            None => None,
        };
        Ok(Some(TurnRequest {
            session_key,
            from_user_id,
            prompt,
            runtime_instructions: None,
            attachments: vec![],
            review_mode,
            override_search_mode: None,
        }))
    }

    pub fn set_last_assistant_text(&self, key: SessionKey, text: Option<&str>) -> Result<()> {
        self.update_session_field(
            key,
            "UPDATE sessions SET last_assistant_text = ?3, updated_at = ?4 WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id, text, now_string()],
        )
    }

    pub fn last_assistant_text(&self, key: SessionKey) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(
            "SELECT last_assistant_text FROM sessions WHERE chat_id = ?1 AND thread_id = ?2",
            params![key.chat_id, key.thread_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .map(|value| value.flatten())
        .map_err(Into::into)
    }

    pub fn audit(
        &self,
        actor_user_id: Option<i64>,
        action: &str,
        details: serde_json::Value,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO audit_log(actor_user_id, action, details_json, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![actor_user_id, action, details.to_string(), now_string()],
        )?;
        Ok(())
    }

    fn init_schema(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS users(
                tg_user_id INTEGER PRIMARY KEY,
                role TEXT NOT NULL,
                allowed INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS sessions(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                chat_id INTEGER NOT NULL,
                thread_id INTEGER NOT NULL,
                session_title TEXT,
                codex_thread_id TEXT,
                force_fresh_thread INTEGER NOT NULL DEFAULT 0,
                cwd TEXT NOT NULL,
                model TEXT,
                reasoning_effort TEXT,
                service_tier TEXT,
                collaboration_mode TEXT,
                session_prompt TEXT,
                sandbox_mode TEXT NOT NULL,
                approval_policy TEXT NOT NULL,
                search_mode TEXT NOT NULL,
                add_dirs_json TEXT NOT NULL,
                creator_user_id INTEGER NOT NULL,
                busy INTEGER NOT NULL DEFAULT 0,
                last_assistant_text TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(chat_id, thread_id)
            );

            CREATE TABLE IF NOT EXISTS turns(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id INTEGER NOT NULL,
                from_user_id INTEGER NOT NULL,
                prompt TEXT NOT NULL,
                review_json TEXT,
                status TEXT NOT NULL,
                assistant_text TEXT,
                started_at TEXT NOT NULL,
                completed_at TEXT,
                FOREIGN KEY(session_id) REFERENCES sessions(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS resident_controller_receipts(
                turn_id INTEGER NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
                attempt TEXT NOT NULL,
                call_id INTEGER NOT NULL,
                request_digest TEXT NOT NULL,
                reply TEXT,
                PRIMARY KEY(turn_id, attempt, call_id)
            );

            CREATE TABLE IF NOT EXISTS handoff_messages(
                chat_id INTEGER NOT NULL, thread_id INTEGER NOT NULL,
                message_id INTEGER NOT NULL, turn_id INTEGER NOT NULL, text TEXT NOT NULL,
                PRIMARY KEY(chat_id,thread_id,message_id),
                FOREIGN KEY(turn_id) REFERENCES turns(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS bot_state(
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS question_messages(
                chat_id INTEGER NOT NULL,
                thread_id INTEGER NOT NULL,
                message_id INTEGER NOT NULL,
                turn_id INTEGER NOT NULL,
                correlation_json TEXT NOT NULL,
                PRIMARY KEY(chat_id, message_id),
                FOREIGN KEY(turn_id) REFERENCES turns(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS original_ingress_order(id INTEGER PRIMARY KEY AUTOINCREMENT,channel TEXT NOT NULL,event_id TEXT NOT NULL,UNIQUE(channel,event_id));
            CREATE TABLE IF NOT EXISTS incoming_updates(
                update_id INTEGER PRIMARY KEY,
                payload_json TEXT NOT NULL,
                status TEXT NOT NULL,
                instance_id TEXT NOT NULL,
                turn_id INTEGER,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS incoming_updates_by_turn ON incoming_updates(turn_id);

            CREATE TABLE IF NOT EXISTS question_answers(
                update_id INTEGER PRIMARY KEY,
                turn_id INTEGER NOT NULL,
                request_id TEXT NOT NULL,
                FOREIGN KEY(update_id) REFERENCES incoming_updates(update_id) ON DELETE CASCADE,
                FOREIGN KEY(turn_id) REFERENCES turns(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS audit_log(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                actor_user_id INTEGER,
                action TEXT NOT NULL,
                details_json TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            ",
        )?;
        conn.execute_batch(ENGINE_FLAG_RETURNS)?;
        conn.execute_batch(ENGINE_FLAG_RETURN_REFUSALS)?;
        conn.execute_batch(ENGINE_FLAG_RETURN_TURNS)?;
        conn.execute_batch(ENGINE_FLAG_HISTORY)?;
        conn.execute_batch(crate::continuity::RETURN_META)?;
        add_column_if_missing(&conn, "turns", "native_thread_id", "TEXT")?;
        add_column_if_missing(
            &conn,
            "turns",
            "execution_harness",
            "TEXT NOT NULL DEFAULT 'codex'",
        )?;
        add_column_if_missing(&conn, "turns", "execution_native_scope", "TEXT")?;
        add_column_if_missing(&conn, "turns", "execution_body", "TEXT")?;
        add_column_if_missing(&conn, "turns", "execution_generation", "TEXT")?;
        add_column_if_missing(&conn, "turns", "resident_attempt", "TEXT")?;
        add_column_if_missing(&conn, "turns", "resident_output_cursor", "INTEGER")?;
        add_column_if_missing(&conn, "turns", "resident_output_anchor", "TEXT")?;
        add_column_if_missing(&conn, "turns", "native_session_usage", "TEXT")?;
        add_column_if_missing(&conn, "turns", "native_model", "TEXT")?;
        add_column_if_missing(&conn, "turns", "model_activation", "TEXT")?;
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS turns_by_owned_history ON turns(session_id,execution_generation,status,id);
            CREATE TABLE IF NOT EXISTS claude_model_activations(
            session_id INTEGER PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
            generation TEXT NOT NULL,id TEXT NOT NULL UNIQUE,model TEXT NOT NULL,
            remaining INTEGER NOT NULL CHECK(remaining>=0))",
        )?;
        add_column_if_missing(&conn, "sessions", "selection_harness", "TEXT")?;
        add_column_if_missing(&conn, "sessions", "selection_model", "TEXT")?;
        add_column_if_missing(&conn, "sessions", "selection_effort", "TEXT")?;
        add_column_if_missing(&conn, "original_ingress_order", "captured_at", "TEXT")?;
        add_column_if_missing(&conn, "incoming_updates", "topic_creation_id", "TEXT")?;
        add_column_if_missing(&conn, "incoming_updates", "media_group_id", "TEXT")?;
        add_column_if_missing(&conn, "incoming_updates", "forwarded_origin_json", "TEXT")?;
        add_column_if_missing(
            &conn,
            "incoming_updates",
            "legacy_forward_context_json",
            "TEXT",
        )?;
        add_column_if_missing(
            &conn,
            "incoming_updates",
            "topic_creation_control",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        add_column_if_missing(&conn, "sessions", "session_title", "TEXT")?;
        add_column_if_missing(&conn, "sessions", "reasoning_effort", "TEXT")?;
        add_column_if_missing(&conn, "sessions", "service_tier", "TEXT")?;
        add_column_if_missing(&conn, "sessions", "collaboration_mode", "TEXT")?;
        add_column_if_missing(&conn, "sessions", "session_prompt", "TEXT")?;
        add_column_if_missing(&conn, "sessions", "topic_folder", "TEXT")?;
        add_column_if_missing(&conn, "sessions", "topic_folder_owner", "INTEGER")?;
        add_column_if_missing(&conn, "sessions", "topic_folder_claim", "TEXT")?;
        add_column_if_missing(
            &conn,
            "sessions",
            "force_fresh_thread",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        // A topic whose Telegram name was observed before session titles
        // followed it keeps a blank title; fill only those, never a summary
        // or a human's explicit title.
        conn.execute(
            "UPDATE sessions SET session_title=(SELECT json_extract(b.value,'$.name.value') FROM bot_state b
               WHERE b.key='topic_catalog:'||sessions.chat_id||':'||sessions.thread_id)
             WHERE thread_id>0 AND trim(coalesce(session_title,''))=''
               AND NOT EXISTS(SELECT 1 FROM bot_state o WHERE o.key='session_title_owner:'||sessions.chat_id||':'||sessions.thread_id)
               AND EXISTS(SELECT 1 FROM bot_state b WHERE b.key='topic_catalog:'||sessions.chat_id||':'||sessions.thread_id
                 AND json_valid(b.value) AND json_type(b.value,'$.name.value')='text'
                 AND trim(json_extract(b.value,'$.name.value'))<>'')",
            [],
        )?;
        Ok(())
    }

    fn seed_admins(&self, admin_ids: &[i64]) -> Result<()> {
        for admin_id in admin_ids {
            self.upsert_user(*admin_id, UserRole::Admin, true)?;
        }
        Ok(())
    }

    fn update_session_field<P>(&self, key: SessionKey, sql: &str, params: P) -> Result<()>
    where
        P: rusqlite::Params,
    {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let changed = conn.execute(sql, params)?;
        if changed == 0 {
            return Err(anyhow!(
                "session not found for chat_id={} thread_id={}",
                key.chat_id,
                key.thread_id
            ));
        }
        Ok(())
    }

    /// Whether a turn of this session other than 'own' is running.
    pub(crate) fn session_turn_running_besides(
        &self,
        key: SessionKey,
        own: Option<i64>,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns t JOIN sessions s ON s.id=t.session_id
               WHERE s.chat_id=?1 AND s.thread_id=?2 AND t.status='running'
                 AND (?3 IS NULL OR t.id<>?3))",
            params![key.chat_id, key.thread_id, own],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn owned_topic_turn_running(
        &self,
        key: SessionKey,
        human: i64,
        turn: i64,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns t
               JOIN sessions s ON s.id=t.session_id
               JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
               WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3
                 AND t.id=?4 AND t.status='running'
                 AND NOT EXISTS(SELECT 1 FROM turns other
                   WHERE other.session_id=s.id AND other.status='running' AND other.id<>t.id))",
            params![key.chat_id, key.thread_id, human, turn],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn turn_status(&self, turn_id: i64) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(
            "SELECT status FROM turns WHERE id = ?1",
            params![turn_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(Into::into)
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        if let Ok(conn) = self.conn.get_mut() {
            let _ = release_instance_lock_for(conn, &self.instance_id);
        }
        #[cfg(test)]
        self.remove_orphan_sidecars();
    }
}

#[cfg(test)]
impl Store {
    /// Many test fixtures drop their `NamedTempFile` before the store. SQLite
    /// then keeps the `-wal`/`-shm` files of a database that no longer
    /// exists, and they accumulate in TMPDIR (a RAM tmpfs on ITACA). Close
    /// both connections first, reader before writer; remove the sidecars only when the main file
    /// is already gone, so a database that still exists is never touched.
    fn remove_orphan_sidecars(&mut self) {
        // The read-only reader closes first: only the writer, closing last,
        // can checkpoint and remove the WAL of a database that still exists.
        for slot in [&mut self.presentation_reader, &mut self.conn] {
            if let (Ok(conn), Ok(memory)) = (slot.get_mut(), Connection::open_in_memory()) {
                drop(std::mem::replace(conn, memory));
            }
        }
        if self.db_path.try_exists().unwrap_or(true) {
            return;
        }
        for suffix in ["-wal", "-shm"] {
            let mut sidecar = self.db_path.clone().into_os_string();
            sidecar.push(suffix);
            let _ = std::fs::remove_file(sidecar);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InterruptedTurnRecovery {
    interrupted_turns: usize,
    busy_sessions: usize,
}

fn map_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRecord> {
    let add_dirs_json: String = row.get(13)?;
    let add_dirs_strings: Vec<String> = serde_json::from_str(&add_dirs_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(13, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let search_mode: String = row.get(12)?;
    Ok(SessionRecord {
        id: row.get(0)?,
        key: SessionKey {
            chat_id: row.get(1)?,
            thread_id: row.get(2)?,
        },
        session_title: row.get(3)?,
        codex_thread_id: row.get(4)?,
        force_fresh_thread: row.get::<_, i64>(5)? != 0,
        updated_at: row.get(17)?,
        cwd: normalize_path(PathBuf::from(row.get::<_, String>(6)?)),
        model: row.get(7)?,
        reasoning_effort: row.get(8)?,
        service_tier: row.get(18)?,
        collaboration_mode: row
            .get::<_, Option<String>>(19)?
            .map(|mode| {
                CollaborationMode::try_from(mode.as_str())
                    .map_err(|_| rusqlite::Error::InvalidQuery)
            })
            .transpose()?,
        session_prompt: row.get(9)?,
        sandbox_mode: row.get(10)?,
        approval_policy: row.get(11)?,
        search_mode: match search_mode.as_str() {
            "live" => SearchMode::Live,
            "cached" => SearchMode::Cached,
            _ => SearchMode::Disabled,
        },
        add_dirs: add_dirs_strings
            .into_iter()
            .map(PathBuf::from)
            .map(normalize_path)
            .collect(),
        busy: row.get::<_, i64>(15)? != 0,
    })
}

fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<()> {
    let pragma = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&pragma)?;
    let columns = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if columns.iter().any(|existing| existing == column) {
        return Ok(());
    }

    conn.execute(
        &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
        [],
    )?;
    Ok(())
}

pub(crate) fn now_string() -> String {
    Utc::now().to_rfc3339()
}

fn release_instance_lock_for(conn: &Connection, instance_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM app_instance_lock WHERE key = 'main' AND instance_id = ?1",
        params![instance_id],
    )?;
    conn.execute(
        "DELETE FROM app_instance_process WHERE instance_id = ?1",
        params![instance_id],
    )
    .ok();
    Ok(())
}

fn stale_instance_cutoff() -> String {
    let seconds = std::env::var("TELECODEX_INSTANCE_STALE_SECONDS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(120);
    (Utc::now() - Duration::seconds(seconds)).to_rfc3339()
}

fn bool_to_i64(value: bool) -> i64 {
    if value { 1 } else { 0 }
}

fn path_vec_to_strings(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|path| path.display().to_string())
        .collect()
}

fn normalize_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.as_os_str().to_string_lossy();
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use tempfile::NamedTempFile;

    use super::*;
    use crate::models::ReviewRequest;

    #[test]
    fn test_store_leaves_no_sidecars_after_its_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let sidecars = |path: &Path| {
            ["-wal", "-shm"].map(|suffix| {
                let mut sidecar = path.as_os_str().to_owned();
                sidecar.push(suffix);
                std::path::PathBuf::from(sidecar).exists()
            })
        };
        // The fixture file is removed while the store is still open.
        let file = NamedTempFile::new_in(dir.path()).unwrap();
        let path = file.path().to_path_buf();
        let store = Store::open(&path, &[100], &defaults()).unwrap();
        store
            .ensure_session(SessionKey::new(100, Some(7)), 100, &defaults())
            .unwrap();
        assert_eq!(sidecars(&path), [true, true]);
        drop(file);
        drop(store);
        assert_eq!(sidecars(&path), [false, false]);
        // A database that still exists keeps its files to SQLite.
        let kept = dir.path().join("kept.sqlite3");
        let first = Store::open(&kept, &[100], &defaults()).unwrap();
        let second = Store::open(&kept, &[100], &defaults());
        drop(second);
        drop(first);
        assert!(kept.exists());
        assert!(Store::open(&kept, &[100], &defaults()).is_ok());
    }

    #[test]
    fn claude_usage_is_bound_to_the_attempt_and_survives_reopen() {
        use serde_json::json;

        let file = NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &defaults()).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults()).unwrap();
        let local;
        let usage = json!({
            "resultId": Uuid::new_v4(),
            "inputTokens": 16, "outputTokens": 8,
            "cacheReadInputTokens": 0, "cacheCreationInputTokens": 0
        });
        {
            let mut conn = store.conn.lock().unwrap();
            let tx = conn.transaction().unwrap();
            tx.execute(
                "INSERT INTO turns(session_id,from_user_id,prompt,status,started_at,execution_harness,native_thread_id)
                 VALUES(?1,100,'fixture','running','today','claude','matched')",
                [session.id],
            )
            .unwrap();
            local = tx.last_insert_rowid();
            let mut outcome = json!({
                "phase": "interrupted", "sessionId": "different", "sessionUsage": usage
            });
            retain_claude_session_usage_on(&tx, local, &outcome).unwrap();
            outcome["sessionId"] = json!("matched");
            outcome["sessionUsage"]["outputTokens"] = json!(-1);
            retain_claude_session_usage_on(&tx, local, &outcome).unwrap();
            assert_eq!(
                tx.query_row(
                    "SELECT native_session_usage FROM turns WHERE id=?1",
                    [local],
                    |r| { r.get::<_, Option<String>>(0) }
                )
                .unwrap(),
                None
            );
            outcome["sessionUsage"] = usage.clone();
            retain_claude_session_usage_on(&tx, local, &outcome).unwrap();
            outcome["sessionUsage"]["outputTokens"] = json!(9);
            retain_claude_session_usage_on(&tx, local, &outcome).unwrap();
            tx.commit().unwrap();
        }
        drop(store);
        let store = Store::open(file.path(), &[100], &defaults()).unwrap();
        let raw: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT native_session_usage FROM turns WHERE id=?1",
                [local],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&raw).unwrap(),
            usage
        );
    }

    fn input(update_id: i64, user_id: i64, text: &str) -> crate::telegram::Update {
        serde_json::from_value(serde_json::json!({
            "update_id":update_id,"message":{
                "message_id":update_id,"message_thread_id":7,
                "from":{"id":user_id,"is_bot":false,"first_name":"Test"},
                "chat":{"id":user_id,"type":"private"},"text":text
            }
        }))
        .unwrap()
    }

    #[test]
    fn harness_selection_is_per_harness_and_clears_part_by_part() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let key = SessionKey::new(100, Some(9));
        store.ensure_session(key, 100, &defaults()).unwrap();
        assert_eq!(
            store.harness_selection(key, "claude").unwrap(),
            (None, None)
        );
        store
            .set_harness_selection(key, "claude", Some("claude-fable-5-2"), None)
            .unwrap();
        store
            .set_harness_selection(key, "claude", None, Some("high"))
            .unwrap();
        assert_eq!(
            store.harness_selection(key, "claude").unwrap(),
            (Some("claude-fable-5-2".into()), Some("high".into()))
        );
        // Another harness never sees it; the Codex session fields stay untouched.
        assert_eq!(store.harness_selection(key, "qwen").unwrap(), (None, None));
        let session = store.get_session(key).unwrap().unwrap();
        assert_eq!(session.model, defaults().model);
        assert_eq!(session.reasoning_effort, defaults().reasoning_effort);
        store.clear_harness_selection(key, "claude", true).unwrap();
        assert_eq!(
            store.harness_selection(key, "claude").unwrap(),
            (None, Some("high".into()))
        );
        store.clear_harness_selection(key, "claude", false).unwrap();
        assert_eq!(
            store.harness_selection(key, "claude").unwrap(),
            (None, None)
        );
        // A selection made under a later harness replaces, never merges with, the old one.
        store
            .set_harness_selection(key, "claude", Some("opus"), Some("max"))
            .unwrap();
        store
            .set_harness_selection(key, "goose", Some("x"), None)
            .unwrap();
        assert_eq!(
            store.harness_selection(key, "goose").unwrap(),
            (Some("x".into()), None)
        );
        assert_eq!(
            store.harness_selection(key, "claude").unwrap(),
            (None, None)
        );
    }

    #[test]
    fn native_reply_model_is_recorded_once_for_the_running_turn() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let key = SessionKey::new(100, Some(10));
        let session = store.ensure_session(key, 100, &defaults()).unwrap();
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO turns(session_id, from_user_id, prompt, status, native_thread_id, started_at) VALUES (?1, 100, 'p', 'running', 'native-1', '2026-11-30T00:00:00Z')",
            params![session.id],
        )
        .unwrap();
        let local = conn.last_insert_rowid();
        for (model, session_id) in [
            ("bad model", "native-1"),
            ("claude-other", "native-2"),
            ("claude-opus-5-5", "native-1"),
            ("claude-later", "native-1"),
        ] {
            let outcome =
                serde_json::json!({"phase":"completed","sessionId":session_id,"nativeModel":model});
            retain_native_model_on(&conn, local, &outcome).unwrap();
        }
        drop(conn);
        assert_eq!(
            store.last_native_model(session.id).unwrap().as_deref(),
            Some("claude-opus-5-5")
        );
    }

    #[test]
    fn reply_handoff_preserves_cutoff_native_scope_and_restart() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults()).unwrap();
        for (index, native, text) in [
            (1, "old-thread", "UNRELATED OLD CONVERSATION"),
            (2, "current-thread", "Earlier decision"),
            (3, "current-thread", "Selected quote"),
            (4, "current-thread", "AFTER CUTOFF"),
        ] {
            let update = input(index, 100, text);
            store.admit_update(&update).unwrap();
            store.begin_update(index).unwrap();
            store.mark_update_queued(index).unwrap();
            let request = TurnRequest {
                session_key: key,
                from_user_id: 100,
                prompt: text.to_string(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            };
            let turn = store.record_turn_started(session.id, &request).unwrap();
            store.link_update_turn(index, turn).unwrap();
            store.record_turn_native_thread(turn, native).unwrap();
            store
                .record_handoff_message(key, turn, index + 100, &format!("Assistant {index}"))
                .unwrap();
            store
                .record_turn_finished(
                    turn,
                    "completed",
                    Some(&format!("Assistant {index} AFTER HUMAN")),
                )
                .unwrap();
        }
        let text = store.reply_handoff_context(key, 3).unwrap().join("\n");
        assert!(text.contains("Earlier decision") && text.contains("Selected quote"));
        assert!(
            !text.contains("UNRELATED")
                && !text.contains("AFTER CUTOFF")
                && !text.contains("Assistant 3")
        );
        let text = store.reply_handoff_context(key, 103).unwrap().join("\n");
        assert!(
            text.contains("Assistant 3")
                && !text.contains("Assistant 3 AFTER HUMAN")
                && !text.contains("AFTER CUTOFF")
        );
        assert!(
            store
                .reply_handoff_context(SessionKey::new(100, Some(8)), 103)
                .is_err()
        );
        assert!(store.reply_handoff_context(key, 999).is_err());
        drop(store);
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        assert!(
            store
                .reply_handoff_context(key, 103)
                .unwrap()
                .join("\n")
                .contains("Selected quote")
        );
    }

    #[test]
    fn command_activity_cleanup_preserves_other_operations_and_restart_drops_live_claims() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let key = SessionKey::new(100, Some(7));
        store
            .save_command_activity(key, "operation", "synthesizing_handoff", 1)
            .unwrap();
        store.clear_command_activity(key, "other").unwrap();
        assert!(
            store
                .bot_state_value("command_activity:100:7")
                .unwrap()
                .is_some()
        );
        store.clear_command_activity(key, "operation").unwrap();
        assert!(
            store
                .bot_state_value("command_activity:100:7")
                .unwrap()
                .is_none()
        );
        store
            .save_command_activity(key, "operation", "creating_topic", 1)
            .unwrap();
        store
            .save_bot_state("handoff_notice:100:8", "Keep context")
            .unwrap();
        drop(store);
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        assert!(
            store
                .bot_state_value("command_activity:100:7")
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .bot_state_value("handoff_notice:100:8")
                .unwrap()
                .as_deref(),
            Some("Keep context")
        );
    }

    #[test]
    fn native_model_observation_is_atomic_and_binding_scoped() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let selected = SessionKey::new(100, Some(7));
        let other = SessionKey::new(100, Some(8));
        for (key, native) in [(selected, "selected-native"), (other, "other-native")] {
            store.ensure_session(key, 100, &defaults()).unwrap();
            store.set_session_codex_thread(key, native).unwrap();
        }
        assert!(
            store
                .record_native_model(selected, 100, "stale-native", "fixture-model", Some("high"))
                .is_err()
        );
        assert!(
            store
                .record_native_model(
                    selected,
                    999,
                    "selected-native",
                    "fixture-model",
                    Some("high")
                )
                .is_err()
        );
        store
            .record_native_model(
                selected,
                100,
                "selected-native",
                "fixture-model",
                Some("high"),
            )
            .unwrap();
        let actual = store.get_session(selected).unwrap().unwrap();
        assert_eq!(actual.model.as_deref(), Some("fixture-model"));
        assert_eq!(actual.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(actual.codex_thread_id.as_deref(), Some("selected-native"));
        let untouched = store.get_session(other).unwrap().unwrap();
        assert_eq!(untouched.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(untouched.reasoning_effort.as_deref(), Some("medium"));
    }

    #[test]
    fn pending_fork_notice_is_consumed_once_without_changing_binding() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let key = SessionKey::new(100, Some(8));
        store.ensure_session(key, 100, &defaults()).unwrap();
        store.set_session_codex_thread(key, "child").unwrap();
        store
            .save_bot_state("fork_notice:child", "Human selected a side topic")
            .unwrap();
        assert_eq!(
            store
                .take_bot_state("fork_notice:child")
                .unwrap()
                .as_deref(),
            Some("Human selected a side topic")
        );
        assert!(store.take_bot_state("fork_notice:child").unwrap().is_none());
        assert_eq!(
            store
                .get_session(key)
                .unwrap()
                .unwrap()
                .codex_thread_id
                .as_deref(),
            Some("child")
        );
    }

    #[test]
    fn uncertain_inputs_are_scoped_to_human_chat_and_topic() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let mut inputs = vec![
            input(1, 100, "this topic"),
            input(2, 100, "other topic"),
            input(3, 100, "other chat"),
            input(4, 200, "other human"),
        ];
        inputs[1].message.as_mut().unwrap().message_thread_id = Some(8);
        inputs[2].message.as_mut().unwrap().chat.id = 200;
        inputs[3].message.as_mut().unwrap().chat.id = 100;
        for update in inputs {
            store.admit_update(&update).unwrap();
            store.begin_update(update.update_id).unwrap();
            store
                .finish_update_dispatch(update.update_id, false)
                .unwrap();
        }
        let callback = serde_json::from_value(serde_json::json!({
            "update_id":5,"callback_query":{"id":"cb","from":{"id":100,"is_bot":false,"first_name":"Test"},
                "data":"q:expired:0:0","message":{"message_id":50,"message_thread_id":7,"chat":{"id":100,"type":"private"}}}
        })).unwrap();
        store.admit_update(&callback).unwrap();
        store.begin_update(5).unwrap();
        store.finish_update_dispatch(5, false).unwrap();
        assert_eq!(
            store
                .uncertain_update_ids(100, SessionKey::new(100, Some(7)))
                .unwrap(),
            vec![5, 1]
        );
        assert_eq!(
            store
                .uncertain_update_ids(100, SessionKey::new(100, Some(8)))
                .unwrap(),
            vec![2]
        );
        assert_eq!(
            store
                .uncertain_update_ids(100, SessionKey::new(200, Some(7)))
                .unwrap(),
            vec![3]
        );
        assert_eq!(
            store
                .uncertain_update_ids(200, SessionKey::new(100, Some(7)))
                .unwrap(),
            vec![4]
        );
    }

    #[test]
    fn telegram_album_members_retain_immutable_group_and_original_ids() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let member = |id, group: Option<&str>| {
            let mut update = serde_json::to_value(input(id, 100, "Caption")).unwrap();
            update["message"]["photo"] =
                serde_json::json!([{ "file_id": format!("photo-{id}"), "width": 1, "height": 1 }]);
            if let Some(group) = group {
                update["message"]["media_group_id"] = serde_json::json!(group);
            }
            serde_json::from_value::<crate::telegram::Update>(update).unwrap()
        };
        // An old poller recorded the first member before it understood albums.
        assert!(store.admit_update(&member(40, None)).unwrap());
        assert!(!store.admit_update(&member(40, Some("album"))).unwrap());
        for id in [41, 42] {
            assert!(store.admit_update(&member(id, Some("album"))).unwrap());
            assert!(!store.admit_update(&member(id, Some("album"))).unwrap());
        }
        // Rollback to an old poller does not modify retained album metadata.
        assert!(!store.admit_update(&member(41, None)).unwrap());
        assert!(store.admit_update(&member(41, Some("different"))).is_err());
        assert_eq!(store.last_update_id().unwrap(), Some(42));
        let conn = store.conn.lock().unwrap();
        let payload: String = conn
            .query_row(
                "SELECT payload_json FROM incoming_updates WHERE update_id=41",
                [],
                |row| row.get(0),
            )
            .unwrap();
        // The old Gateway's deserialized duplicate produces these exact bytes.
        assert_eq!(payload, serde_json::to_string(&member(41, None)).unwrap());
        let saved = conn
            .prepare("SELECT update_id,media_group_id FROM incoming_updates ORDER BY update_id")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            saved,
            vec![
                (40, None),
                (41, Some("album".into())),
                (42, Some("album".into()))
            ]
        );
    }

    #[test]
    fn quoted_or_callback_album_metadata_cannot_change_the_original_payload() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let mut quoted = serde_json::to_value(input(40, 100, "Reply")).unwrap();
        quoted["message"]["reply_to_message"] = serde_json::json!({
            "message_id": 30, "caption": "Photo", "media_group_id": "album",
        });
        let sender = quoted["message"]["from"].clone();
        let mut callback_message = quoted["message"].clone();
        callback_message["media_group_id"] = serde_json::json!("album");
        let callback = serde_json::json!({
            "update_id": 41,
            "callback_query": {
                "id": "callback", "from": sender, "message": callback_message, "data": "fixture",
            },
        });
        for (id, raw) in [(40, quoted), (41, callback)] {
            let input: crate::telegram::Update = serde_json::from_value(raw).unwrap();
            assert!(store.admit_update(&input).unwrap());
            let mut predecessor = input.clone();
            if let Some(message) = predecessor
                .callback_query
                .as_mut()
                .and_then(|callback| callback.message.as_mut())
            {
                message.media_group_id = None;
            }
            assert!(!store.admit_update(&predecessor).unwrap());
            let saved: (String, Option<String>) = store
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT payload_json,media_group_id FROM incoming_updates WHERE update_id=?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(saved, (serde_json::to_string(&predecessor).unwrap(), None));
        }
    }

    #[test]
    fn forwarded_origin_journal_is_immutable_and_predecessor_compatible() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let predecessor = input(40, 100, "Forwarded data");
        let mut modern = predecessor.clone();
        modern.forwarded_origin = Some(serde_json::json!({
            "type":"hidden_user", "sender_user_name":"Original author", "date":1
        }));
        assert!(store.admit_update(&modern).unwrap());
        assert!(!store.admit_update(&predecessor).unwrap());
        assert!(!store.admit_update(&modern).unwrap());
        let saved: (String, String) = store.conn.lock().unwrap().query_row(
            "SELECT payload_json,forwarded_origin_json FROM incoming_updates WHERE update_id=40",
            [], |row| Ok((row.get(0)?, row.get(1)?))
        ).unwrap();
        assert_eq!(saved.0, serde_json::to_string(&predecessor).unwrap());
        assert_eq!(
            saved.1,
            modern.forwarded_origin.as_ref().unwrap().to_string()
        );
        modern.forwarded_origin.as_mut().unwrap()["date"] = serde_json::json!(2);
        assert!(store.admit_update(&modern).is_err());
    }

    #[test]
    fn input_admission_is_atomic_idempotent_and_does_not_rewind_offset() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let first = input(40, 100, "one");
        assert!(store.admit_update(&first).unwrap());
        assert_eq!(store.last_update_id().unwrap(), Some(40));
        assert!(!store.admit_update(&first).unwrap());
        assert!(store.admit_update(&input(39, 100, "older")).unwrap());
        assert_eq!(store.last_update_id().unwrap(), Some(40));
        assert!(store.admit_update(&input(40, 100, "changed")).is_err());
        store.begin_update(40).unwrap();
        assert!(store.begin_update(40).is_err());
        // An actual SQLite write fault cannot acknowledge absent input.
        {
            let conn = store.conn.lock().unwrap();
            conn.execute_batch(
                "CREATE TRIGGER refuse_input BEFORE INSERT ON incoming_updates
                BEGIN SELECT RAISE(ABORT, 'synthetic admission fault'); END;",
            )
            .unwrap();
        }
        assert!(store.admit_update(&input(41, 100, "fault")).is_err());
        assert_eq!(store.last_update_id().unwrap(), Some(40));
        let conn = store.conn.lock().unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM incoming_updates WHERE update_id=41",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }

    #[test]
    fn restart_preserves_interrupted_input_without_automatic_replay() {
        let tmp = NamedTempFile::new().unwrap();
        {
            let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
            store
                .admit_update(&input(1, 100, "before dispatch"))
                .unwrap();
            store.admit_update(&input(2, 100, "queued")).unwrap();
            store.begin_update(2).unwrap();
            store.mark_update_queued(2).unwrap();
            store.admit_update(&input(3, 200, "other human")).unwrap();
            store.admit_update(&input(4, 100, "completed")).unwrap();
            store.begin_update(4).unwrap();
            store.finish_update_dispatch(4, true).unwrap();
        }
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        assert_eq!(store.last_update_id().unwrap(), Some(4));
        assert_eq!(
            store
                .uncertain_update_ids(100, SessionKey::new(100, Some(7)))
                .unwrap(),
            vec![2, 1]
        );
        assert_eq!(
            store
                .uncertain_update_ids(200, SessionKey::new(200, Some(7)))
                .unwrap(),
            vec![3]
        );
        assert!(!store.admit_update(&input(2, 100, "queued")).unwrap());
        assert!(store.begin_update(2).is_err());
        let conn = store.conn.lock().unwrap();
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM turns", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            0
        );
        let original: String = conn
            .query_row(
                "SELECT payload_json FROM incoming_updates WHERE update_id=2",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&original).unwrap()["message"]["text"],
            "queued"
        );
    }

    #[test]
    fn input_turn_link_cannot_be_replaced_or_finished_by_dispatcher() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        store.admit_update(&input(1, 100, "turn")).unwrap();
        store.begin_update(1).unwrap();
        store.mark_update_queued(1).unwrap();
        store.link_update_turn(1, 42).unwrap();
        assert!(store.link_update_turn(1, 43).is_err());
        store.finish_update_dispatch(1, true).unwrap();
        {
            let conn = store.conn.lock().unwrap();
            let row: (String, i64) = conn
                .query_row(
                    "SELECT status,turn_id FROM incoming_updates WHERE update_id=1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(row, ("started".to_string(), 42));
        }
        store.finish_update_turn(1, false).unwrap();
        assert_eq!(
            store
                .uncertain_update_ids(100, SessionKey::new(100, Some(7)))
                .unwrap(),
            vec![1]
        );
    }

    /// The reaction lifecycle on the real schema of a Codex turn: the
    /// original's native receipt is the acceptance, the completed turn is
    /// done for it and its acknowledged steers (also one acknowledged after
    /// completion), an unacknowledged steer is not settled, each stage is
    /// claimed once, and a later failure or receipt never replaces done.
    #[test]
    fn codex_turn_reaction_lifecycle_is_claimed_once_and_never_downgraded() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults()).unwrap();
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: "first".to_string(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let turn = store.record_turn_started(session.id, &request).unwrap();
        store.admit_update(&input(1, 100, "first")).unwrap();
        store.begin_update(1).unwrap();
        store.mark_update_queued(1).unwrap();
        store.link_update_turn(1, turn).unwrap();
        for id in [2, 3, 4] {
            store.admit_update(&input(id, 100, "steer")).unwrap();
            store.begin_update(id).unwrap();
            store.begin_update_steer(id, turn).unwrap();
        }
        store.accept_update_steer(2).unwrap();
        store.record_turn_native_thread(turn, "thread").unwrap();
        store.native_input_receipt(turn, None, "native").unwrap();
        assert_eq!(
            store.claim_reaction_lifecycle().unwrap(),
            vec![(100, 1, "accepted".to_owned())]
        );
        assert!(store.claim_reaction_lifecycle().unwrap().is_empty());
        // Telegram accepted the answer: the completed turn is done for it.
        store.record_turn_answer_sent(turn).unwrap();
        store
            .record_turn_finished(turn, "completed", Some("answer"))
            .unwrap();
        store.accept_update_steer(3).unwrap();
        store.mark_update_steer_undetermined(4).unwrap();
        assert_eq!(
            store.claim_reaction_lifecycle().unwrap(),
            vec![
                (100, 1, "done".to_owned()),
                (100, 2, "done".to_owned()),
                (100, 3, "done".to_owned())
            ]
        );
        store.record_turn_finished(turn, "failed", None).unwrap();
        assert!(store.claim_reaction_lifecycle().unwrap().is_empty());

        // A turn that fails without an answer is marked failed once.
        let failing = store.record_turn_started(session.id, &request).unwrap();
        store.admit_update(&input(5, 100, "second")).unwrap();
        store.begin_update(5).unwrap();
        store.mark_update_queued(5).unwrap();
        store.link_update_turn(5, failing).unwrap();
        store.record_turn_finished(failing, "failed", None).unwrap();
        assert_eq!(
            store.claim_reaction_lifecycle().unwrap(),
            vec![(100, 5, "failed".to_owned())]
        );
    }

    #[test]
    fn acknowledged_steers_share_outcome_even_when_ack_is_recorded_after_completion() {
        for (status, expected) in [("completed", "settled"), ("failed", "undetermined")] {
            for late_ack in [false, true] {
                let tmp = NamedTempFile::new().unwrap();
                let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
                let key = SessionKey::new(100, Some(7));
                let session = store.ensure_session(key, 100, &defaults()).unwrap();
                let request = TurnRequest {
                    session_key: key,
                    from_user_id: 100,
                    prompt: "first".to_string(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                };
                let turn_id = store.record_turn_started(session.id, &request).unwrap();
                for id in [1, 2, 3] {
                    store
                        .admit_update(&input(id, 100, "additional input"))
                        .unwrap();
                    store.begin_update(id).unwrap();
                    store.begin_update_steer(id, turn_id).unwrap();
                }
                if !late_ack {
                    store.accept_update_steer(1).unwrap();
                }
                store.record_turn_finished(turn_id, status, None).unwrap();
                if late_ack {
                    store.accept_update_steer(1).unwrap();
                }
                // Completion cannot confirm that an unacknowledged input was accepted.
                store.mark_update_steer_undetermined(2).unwrap();
                // A never-sent or definitely rejected input may still enter the queue.
                store.reject_update_steer(3).unwrap();
                store.mark_update_queued(3).unwrap();
                store.finish_update_dispatch(1, true).unwrap();
                let conn = store.conn.lock().unwrap();
                let states: Vec<(String, Option<i64>)> = conn
                    .prepare("SELECT status,turn_id FROM incoming_updates ORDER BY update_id")
                    .unwrap()
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                    .unwrap()
                    .collect::<rusqlite::Result<_>>()
                    .unwrap();
                assert_eq!(
                    states,
                    vec![
                        (expected.to_string(), Some(turn_id)),
                        ("undetermined".to_string(), Some(turn_id)),
                        ("queued".to_string(), None)
                    ]
                );
            }
        }
    }

    #[test]
    fn restart_preserves_an_unacknowledged_steer_and_its_turn_link() {
        let tmp = NamedTempFile::new().unwrap();
        {
            let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
            store
                .admit_update(&input(1, 100, "possibly transmitted"))
                .unwrap();
            store.begin_update(1).unwrap();
            store.begin_update_steer(1, 42).unwrap();
        }
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        assert_eq!(
            store
                .uncertain_update_ids(100, SessionKey::new(100, Some(7)))
                .unwrap(),
            vec![1]
        );
        let conn = store.conn.lock().unwrap();
        let turn: i64 = conn
            .query_row(
                "SELECT turn_id FROM incoming_updates WHERE update_id=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(turn, 42);
    }

    #[test]
    fn writer_transactions_hold_the_write_lock_from_their_first_read() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let other = rusqlite::Connection::open(tmp.path()).unwrap();
        other.busy_timeout(std::time::Duration::ZERO).unwrap();
        let write = "INSERT OR REPLACE INTO bot_state(key,value) VALUES('external-writer','1')";
        {
            let mut conn = store.conn.lock().unwrap();
            let tx = conn.transaction().unwrap();
            let _: i64 = tx
                .query_row("SELECT count(*) FROM bot_state", [], |row| row.get(0))
                .unwrap();
            // Another process cannot commit between this transaction's read
            // and its write, so the write cannot fail on a stale snapshot.
            let refused = other.execute(write, []).unwrap_err();
            assert_eq!(
                refused.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseBusy)
            );
            tx.execute(
                "INSERT OR REPLACE INTO bot_state(key,value) VALUES('last_update_id','1')",
                [],
            )
            .unwrap();
            tx.commit().unwrap();
        }
        other.execute(write, []).unwrap();
    }

    #[test]
    fn a_topic_cannot_bind_a_directory_another_conversation_uses() {
        let db = NamedTempFile::new().unwrap();
        let dirs = tempfile::tempdir().unwrap();
        let store = Store::open(db.path(), &[100], &defaults()).unwrap();
        let first = SessionKey::new(100, Some(10));
        let second = SessionKey::new(100, Some(11));
        let retired = SessionKey::new(100, Some(12));
        for key in [first, second, retired] {
            store.ensure_session(key, 100, &defaults()).unwrap();
        }
        let folder = dirs.path().join("First--100-10");
        std::fs::create_dir(&folder).unwrap();
        store
            .reserve_topic_folder(first, 100, &folder, None)
            .unwrap();
        store.set_session_cwd(first, &folder).unwrap();
        // The same directory, a checkout inside it, or a parent holding it.
        for taken in [
            folder.clone(),
            folder.join("checkout"),
            dirs.path().to_path_buf(),
        ] {
            let refused = store.set_session_cwd(second, &taken).unwrap_err();
            assert!(refused.to_string().contains("topic 10"), "{refused:#}");
        }
        let elsewhere = dirs.path().join("Second--100-11");
        std::fs::create_dir(&elsewhere).unwrap();
        store.set_session_cwd(second, &elsewhere).unwrap();
        // The topic itself may select a checkout inside its own folder.
        store
            .set_session_cwd(first, &folder.join("checkout"))
            .unwrap();
        // A retired topic holds no directory.
        let old = dirs.path().join("Old--100-12");
        store.set_session_cwd(retired, &old).unwrap();
        assert!(store.set_session_cwd(second, &old).is_err());
        store
            .save_bot_state("native_writer_hold:100:12", "retired-topic:fixture")
            .unwrap();
        store.set_session_cwd(second, &old).unwrap();
    }

    pub(super) fn defaults() -> SessionDefaults {
        SessionDefaults {
            cwd: std::env::current_dir().unwrap(),
            model: Some("gpt-5.4".to_string()),
            reasoning_effort: Some("medium".to_string()),
            session_prompt: None,
            sandbox_mode: "read-only".to_string(),
            approval_policy: "never".to_string(),
            search_mode: SearchMode::Disabled,
            add_dirs: vec![],
        }
    }

    fn mark_turn_and_session_stale(db_path: &std::path::Path, turn_id: i64, key: SessionKey) {
        let stale = (Utc::now() - Duration::seconds(300)).to_rfc3339();
        let conn = rusqlite::Connection::open(db_path).unwrap();
        conn.execute(
            "UPDATE turns SET started_at = ?1 WHERE id = ?2",
            rusqlite::params![stale, turn_id],
        )
        .unwrap();
        conn.execute(
            "UPDATE sessions SET updated_at = ?1 WHERE chat_id = ?2 AND thread_id = ?3",
            rusqlite::params![stale, key.chat_id, key.thread_id],
        )
        .unwrap();
    }

    #[test]
    fn seeds_admins_and_sessions() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let admin = store.get_user(100).unwrap().unwrap();
        assert!(admin.allowed);
        assert_eq!(admin.role, UserRole::Admin);

        let session = store
            .ensure_session(SessionKey::new(1, Some(10)), 100, &defaults())
            .unwrap();
        assert_eq!(session.key.thread_id, 10);
    }

    #[test]
    fn records_turns() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let session = store
            .ensure_session(SessionKey::new(1, Some(10)), 100, &defaults())
            .unwrap();
        let request = TurnRequest {
            session_key: session.key,
            from_user_id: 100,
            prompt: "hello".to_string(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: Some(ReviewRequest {
                base: Some("main".to_string()),
                commit: None,
                uncommitted: false,
                title: None,
                prompt: None,
            }),
            override_search_mode: None,
        };
        let turn_id = store.record_turn_started(session.id, &request).unwrap();
        store
            .record_turn_finished(turn_id, "completed", Some("answer"))
            .unwrap();
        let last = store.last_assistant_text(session.key).unwrap();
        assert!(last.is_none());
    }

    #[test]
    fn recovers_interrupted_turns_on_startup() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let session = store
            .ensure_session(SessionKey::new(1, Some(10)), 100, &defaults())
            .unwrap();
        let request = TurnRequest {
            session_key: session.key,
            from_user_id: 100,
            prompt: "hello".to_string(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let turn_id = store.record_turn_started(session.id, &request).unwrap();
        store.set_session_busy(session.key, true).unwrap();
        drop(store);
        mark_turn_and_session_stale(tmp.path(), turn_id, session.key);

        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let session = store.get_session(session.key).unwrap().unwrap();

        assert!(!session.busy);
        assert_eq!(
            store.turn_status(turn_id).unwrap().as_deref(),
            Some("failed")
        );
        let notice: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT assistant_text FROM turns WHERE id=?1",
                params![turn_id],
                |row| row.get(0),
            )
            .unwrap();
        assert!(notice.contains("Native execution and delivery remain unconfirmed"));
        assert!(notice.contains("inspect the original before retrying"));
    }

    #[test]
    fn recovers_fresh_predecessor_turns_after_exclusive_claim() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let session = store
            .ensure_session(SessionKey::new(1, Some(10)), 100, &defaults())
            .unwrap();
        let request = TurnRequest {
            session_key: session.key,
            from_user_id: 100,
            prompt: "hello".to_string(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let turn_id = store.record_turn_started(session.id, &request).unwrap();
        store.set_session_busy(session.key, true).unwrap();
        drop(store);

        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let session = store.get_session(session.key).unwrap().unwrap();

        assert!(!session.busy);
        assert_eq!(
            store.turn_status(turn_id).unwrap().as_deref(),
            Some("failed")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn takes_the_journal_at_once_from_an_owner_whose_process_exited() {
        let tmp = NamedTempFile::new().unwrap();
        let first = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        // A live owner (this very process) keeps its lease.
        assert!(Store::open(tmp.path(), &[100], &defaults()).is_err());
        // The same owner record, but its process has exited (SIGKILL, crash).
        let mut child = std::process::Command::new("true").spawn().unwrap();
        child.wait().unwrap();
        first
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE app_instance_process SET pid=?1 WHERE instance_id=?2",
                params![i64::from(child.id()), first.instance_id],
            )
            .unwrap();
        let second = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        assert_ne!(second.instance_id, first.instance_id);
        // The departed owner can no longer renew its lease.
        assert_eq!(
            first.heartbeat_instance().unwrap_err().to_string(),
            INSTANCE_LOCK_LOST_ERROR
        );
        // An owner that left no identity (a predecessor binary) keeps the lease rule.
        second
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM app_instance_process", [])
            .unwrap();
        assert!(Store::open(tmp.path(), &[100], &defaults()).is_err());
    }

    #[test]
    fn refuses_second_live_instance() {
        let tmp = NamedTempFile::new().unwrap();
        let _store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let second = Store::open(tmp.path(), &[100], &defaults());

        assert!(second.is_err());
        assert!(format!("{:#}", second.err().unwrap()).contains("already owned by live instance"));
    }

    #[test]
    fn builds_retry_request_for_failed_turn() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let session = store
            .ensure_session(SessionKey::new(1, Some(10)), 100, &defaults())
            .unwrap();
        let request = TurnRequest {
            session_key: session.key,
            from_user_id: 100,
            prompt: "hello".to_string(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: Some(ReviewRequest {
                base: Some("main".to_string()),
                commit: None,
                uncommitted: false,
                title: None,
                prompt: Some("review this".to_string()),
            }),
            override_search_mode: None,
        };
        let turn_id = store.record_turn_started(session.id, &request).unwrap();
        store.record_turn_finished(turn_id, "failed", None).unwrap();

        let retry = store
            .retry_request_for_turn(turn_id, session.key, 200)
            .unwrap()
            .unwrap();

        assert_eq!(retry.from_user_id, 200);
        assert_eq!(retry.prompt, "hello");
        assert!(retry.attachments.is_empty());
        assert_eq!(retry.review_mode.unwrap().base.as_deref(), Some("main"));
    }

    #[test]
    fn builds_retry_request_for_failed_turn_with_null_review_json() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let session = store
            .ensure_session(SessionKey::new(1, Some(10)), 100, &defaults())
            .unwrap();
        let request = TurnRequest {
            session_key: session.key,
            from_user_id: 100,
            prompt: "hello".to_string(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let turn_id = store.record_turn_started(session.id, &request).unwrap();
        store.record_turn_finished(turn_id, "failed", None).unwrap();
        {
            let conn = store.conn.lock().expect("store mutex poisoned");
            conn.execute(
                "UPDATE turns SET review_json = NULL WHERE id = ?1",
                rusqlite::params![turn_id],
            )
            .unwrap();
        }

        let retry = store
            .retry_request_for_turn(turn_id, session.key, 200)
            .unwrap()
            .unwrap();

        assert_eq!(retry.from_user_id, 200);
        assert_eq!(retry.prompt, "hello");
        assert!(retry.review_mode.is_none());
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET execution_harness='claude' WHERE id=?1",
                [turn_id],
            )
            .unwrap();
        assert!(
            store
                .retry_request_for_turn(turn_id, session.key, 200)
                .unwrap()
                .is_none()
        );
    }
    #[test]
    fn human_interactions_recover_tasks_without_resurrecting_native_channels() {
        use crate::{store::HumanInteraction, user_input::NativeRequestId};
        let tmp = NamedTempFile::new().unwrap();
        let key = SessionKey::new(100, Some(7));
        let mut item = HumanInteraction {
            id: "blocking".into(),
            kind: "native".into(),
            state: "pending".into(),
            requester: 100,
            native_thread: "native-origin".into(),
            local_turn: 0,
            title: "Question".into(),
            action: "Choose".into(),
            blocking: true,
            source: serde_json::json!({"requestId":serde_json::to_string(&NativeRequestId::Number(17)).unwrap()}),
        };
        {
            let store = Store::open(tmp.path(), &[100, 101], &defaults()).unwrap();
            let session = store.ensure_session(key, 100, &defaults()).unwrap();
            store
                .set_session_codex_thread(key, "native-origin")
                .unwrap();
            let turn = store
                .record_turn_started(
                    session.id,
                    &TurnRequest {
                        session_key: key,
                        from_user_id: 100,
                        prompt: "test".into(),
                        runtime_instructions: None,
                        attachments: vec![],
                        review_mode: None,
                        override_search_mode: None,
                    },
                )
                .unwrap();
            item.local_turn = turn;
            store.save_interaction(key, &item, None).unwrap();
            item.id = "nonblocking".into();
            item.source["requestId"] = serde_json::json!(
                serde_json::to_string(&NativeRequestId::String("17".into())).unwrap()
            );
            item.blocking = false;
            store.save_interaction(key, &item, None).unwrap();
            assert!(
                store
                    .transition_interaction(key, 100, "blocking", "pending", "answering")
                    .unwrap()
            );
            store
                .finish_native_interactions(turn, Some(&NativeRequestId::Number(17)), true)
                .unwrap();
            assert_eq!(
                store
                    .interaction(key, 100, "blocking")
                    .unwrap()
                    .unwrap()
                    .state,
                "answered"
            );
            assert_eq!(
                store
                    .interaction(key, 100, "nonblocking")
                    .unwrap()
                    .unwrap()
                    .state,
                "pending"
            );
            item.id = "lost-answer".into();
            store.save_interaction(key, &item, None).unwrap();
            store
                .transition_interaction(key, 100, &item.id, "pending", "answering")
                .unwrap();
            item.id = "open-question".into();
            store.save_interaction(key, &item, None).unwrap();
            item.kind = "task".into();
            item.id = "phone".into();
            store
                .save_human_tasks(key, &[("phone".into(), item.clone())])
                .unwrap();
            item.id = "transaction-first".into();
            let first = item.clone();
            item.id = "transaction-second".into();
            item.requester = 101;
            assert!(
                store
                    .save_human_tasks(
                        key,
                        &[("first".into(), first), ("second".into(), item.clone())]
                    )
                    .is_err()
            );
            assert!(
                store
                    .interaction(key, 100, "transaction-first")
                    .unwrap()
                    .is_none()
            );
            assert!(store.interactions(key, 101).unwrap().is_empty());
            assert!(
                store
                    .interaction(SessionKey::new(100, Some(8)), 100, "phone")
                    .unwrap()
                    .is_none()
            );
            store.record_interaction_message(key, 600, "phone").unwrap();
            store
                .record_turn_finished(turn, "completed", Some("done"))
                .unwrap();
        }
        let store = Store::open(tmp.path(), &[100, 101], &defaults()).unwrap();
        assert_eq!(
            store
                .interaction(key, 100, "lost-answer")
                .unwrap()
                .unwrap()
                .state,
            "unknown"
        );
        assert_eq!(
            store
                .interaction(key, 100, "open-question")
                .unwrap()
                .unwrap()
                .state,
            "expired"
        );
        assert_eq!(
            store.interaction(key, 100, "phone").unwrap().unwrap().state,
            "pending"
        );
        assert_eq!(
            store.interaction_message(key, 600).unwrap().as_deref(),
            Some("phone")
        );
        assert!(
            !store
                .transition_interaction(key, 101, "phone", "pending", "completed")
                .unwrap()
        );
        store.set_session_codex_thread(key, "replacement").unwrap();
        assert_eq!(
            store.interaction(key, 100, "phone").unwrap().unwrap().state,
            "source_changed"
        );
        assert!(!store.answer_human_task(key, 100, "phone", 700).unwrap());
        store
            .set_session_codex_thread(key, "native-origin")
            .unwrap();
        assert!(store.answer_human_task(key, 100, "phone", 700).unwrap());
        assert!(!store.answer_human_task(key, 100, "phone", 700).unwrap());
        assert_eq!(
            store
                .interaction(key, 100, "phone")
                .unwrap()
                .unwrap()
                .source["delivery"],
            "unknown"
        );
    }
    #[test]
    fn forgetting_a_topic_cascades_only_its_human_requests_and_message_receipts() {
        let tmp = NamedTempFile::new().unwrap();
        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        for topic in [7, 8] {
            let key = SessionKey::new(100, Some(topic));
            let session = store.ensure_session(key, 100, &defaults()).unwrap();
            store.set_session_codex_thread(key, "origin").unwrap();
            let turn = store
                .record_turn_started(
                    session.id,
                    &TurnRequest {
                        session_key: key,
                        from_user_id: 100,
                        prompt: "test".into(),
                        runtime_instructions: None,
                        attachments: vec![],
                        review_mode: None,
                        override_search_mode: None,
                    },
                )
                .unwrap();
            let item = HumanInteraction {
                id: format!("task-{topic}"),
                kind: "task".into(),
                state: "pending".into(),
                requester: 100,
                native_thread: "origin".into(),
                local_turn: turn,
                title: "Phone".into(),
                action: "Test".into(),
                blocking: false,
                source: serde_json::json!({}),
            };
            store
                .save_human_tasks(key, &[("phone".into(), item.clone())])
                .unwrap();
            store
                .record_interaction_message(key, 600, &item.id)
                .unwrap();
            store
                .record_turn_finished(turn, "completed", Some("done"))
                .unwrap();
        }
        store.delete_session(SessionKey::new(100, Some(7))).unwrap();
        assert!(
            store
                .interactions(SessionKey::new(100, Some(7)), 100)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .interaction_message(SessionKey::new(100, Some(7)), 600)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .interactions(SessionKey::new(100, Some(8)), 100)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            store
                .interaction_message(SessionKey::new(100, Some(8)), 600)
                .unwrap()
                .as_deref(),
            Some("task-8")
        );
        assert_eq!(
            store
                .conn
                .lock()
                .unwrap()
                .query_row("PRAGMA foreign_key_check", [], |_| Ok(()))
                .optional()
                .unwrap(),
            None
        );
    }

    /// SabioAstra's #1582 review, item 5: a consultation's answer is the
    /// result of the turn linked to it when that turn was recorded, never a
    /// later turn whose prompt quotes the obligation; the link is written
    /// with the turn or not at all, at the submission point, once; a return
    /// proven unsent drops it and its next submission links its own turn.
    #[test]
    fn a_consultation_answer_is_its_linked_turn_not_a_later_quote() {
        let file = NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &defaults()).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults()).unwrap();
        let request = |prompt: &str| TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: prompt.into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let turns = || -> i64 {
            store
                .conn
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM turns", [], |r| r.get(0))
                .unwrap()
        };
        let start = |prompt: &str, link: Option<&str>| {
            store.record_turn_started_mode(session.id, &request(prompt), None, link)
        };
        let submit = |dedup: &str| {
            assert!(
                store
                    .engine_flag_return_move(dedup, ",retained,", "submitting")
                    .unwrap()
            );
        };
        let o1 = "obligation:o1";
        assert!(store.engine_flag_return_retain(key, 100, o1, "q1").unwrap());
        // Not at its submission point: no turn may claim it.
        assert!(start("[obligation o1] q1", Some(o1)).is_err());
        assert_eq!(turns(), 0, "the refused link takes its turn with it");
        // Submitted, proven unsent: the link goes with it.
        submit(o1);
        let unsent = start("[obligation o1] q1", Some(o1)).unwrap();
        store.record_turn_finished(unsent, "failed", None).unwrap();
        store.engine_flag_return_outcome(o1, false, true).unwrap();
        submit(o1);
        let linked = start("[obligation o1] q1", Some(o1)).unwrap();
        // A second turn for the same submission is refused, with its turn.
        let before = turns();
        assert!(start("[obligation o1] again", Some(o1)).is_err());
        assert_eq!(turns(), before);
        store
            .record_turn_finished(linked, "completed", Some("linked answer"))
            .unwrap();
        store.engine_flag_return_outcome(o1, true, false).unwrap();
        // A later turn quotes the obligation and ends after it.
        let quote = start("you said [obligation o1]", None).unwrap();
        store
            .record_turn_finished(quote, "completed", Some("quoted answer"))
            .unwrap();
        let due = store.engine_flag_obligation_answers().unwrap();
        assert_eq!(
            due.iter()
                .map(|a| (a.dedup.as_str(), a.turn, a.answer.as_deref()))
                .collect::<Vec<_>>(),
            [(o1, linked, Some("linked answer"))]
        );
        // A turn that failed past its submission point (`uncertain`) is
        // answered from its linked turn too.
        let o2 = "obligation:o2";
        assert!(store.engine_flag_return_retain(key, 100, o2, "q2").unwrap());
        submit(o2);
        let failed = start("q2", Some(o2)).unwrap();
        store.record_turn_finished(failed, "failed", None).unwrap();
        store.engine_flag_return_outcome(o2, false, false).unwrap();
        // An ordinary retained return needs no link.
        assert!(
            store
                .engine_flag_return_retain(key, 100, "ret:1", "r")
                .unwrap()
        );
        submit("ret:1");
        start("r", Some("ret:1")).unwrap();
        let due = store.engine_flag_obligation_answers().unwrap();
        assert_eq!(
            due.iter()
                .map(|a| (a.dedup.as_str(), a.turn, a.status.as_str()))
                .collect::<Vec<_>>(),
            [(o1, linked, "completed"), (o2, failed, "failed")]
        );
        assert!(store.engine_flag_return_answered(o1).unwrap());
        assert!(store.engine_flag_return_answered(o2).unwrap());
        assert!(store.engine_flag_obligation_answers().unwrap().is_empty());
    }
}
