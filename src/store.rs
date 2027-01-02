use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Context, Result, anyhow};
use chrono::{Duration, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

#[cfg(test)]
mod before;
#[cfg(test)]
pub(crate) use before::ConversationInputEvent;
mod acceptance_reactions;
mod artifacts;
pub(crate) use artifacts::ArtifactRecord;
mod conversation_entry;
pub(crate) use conversation_entry::no_thread;
mod conversation_inputs;
pub(crate) use conversation_inputs::PrivateMatrixOrigin;
mod conversation_routing;
pub(crate) use conversation_routing::ChoiceDecision;
pub use conversation_routing::{
    ConversationFocus, ConversationReply, ConversationRouteAction, ConversationRouting,
};
mod conversation_requests;
pub use conversation_requests::ConversationRequest;
mod coordination_graph;
mod creation;
pub(crate) use creation::TelegramUpdateAdmission;
mod dialogue;
mod gateway_goals;
mod goal_alerts;
mod goal_controls;
mod goal_delegations;
mod goal_recovery;
mod goal_retries;
mod heartbeat;
#[cfg(test)]
pub use heartbeat::HeartbeatReportSource;
pub(crate) use heartbeat::producer::Check as HeartbeatCheck;
pub use heartbeat::{
    HeartbeatCommand, HeartbeatInboxSource, HeartbeatLane, HeartbeatProducerContract,
    HeartbeatPurpose, HeartbeatResources, HeartbeatReviewContract, HeartbeatReviewTask,
};
mod execution;
mod general_deliveries;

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
mod live_context;
mod live_tasks;
mod silence;
pub(crate) use late_originals::utc_minute;
mod original_delivery;
pub(crate) use live_context::{
    LiveContextCommand, invalid_native_command as invalid_live_context_command,
};
mod matrix;
mod new_core;
pub(crate) use matrix::foreground::{WeCommission, WeOriginal, WePhase, WeSelection};
pub(crate) use matrix::inbox::{
    Page as MatrixInboxPage, ReadFailure as MatrixInboxReadFailure,
    Selection as MatrixInboxSelection,
};
pub(crate) use matrix::publication::{
    PublicationCompletion, PublicationConfig, PublicationRequest,
};
pub(crate) use matrix::response::Command as MatrixResponseCommand;
pub use matrix::{MatrixAuthor, MatrixReadPage, MatrixReturn, MatrixSubmission};
mod portable_rollout;
mod rollout_continuation;
mod routed_portable;
#[cfg(target_os = "linux")]
#[cfg(target_os = "linux")]
mod routing;
mod session_requests;
pub(crate) use session_requests::{
    MAX_LOCAL_SESSION_DEPENDENCIES, NewEngineStanding, NewEngineState, SessionDependencyLimit,
    SessionRequest,
};
mod workflows;
pub(crate) use workflows::ReturnDispatch;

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

mod stopping;
mod voice;
pub use conversation_inputs::{ConversationInput, ConversationPlayback, ConversationVoice};
pub use stopping::{StopOperation, StopTarget};
mod continuity_seed;
mod general_quota;
mod lean_resume;
mod native_recovery;
mod observer_cards;
mod project_checkpoint;
pub(crate) mod provider_quota;
mod retired_fallback;
mod retired_tables;
mod workspace_migration;
pub(crate) use project_checkpoint::ProjectEvidence;
mod identity_alerts;
mod new_topic_harness;
mod observer_freshness;
mod presentation;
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
pub use interactions::HumanInteraction;
pub(crate) use new_topic_harness::NewTopicPolicy;
pub(crate) use session_archive::{ArchiveAction, ArchiveScope, Decision, Unsettled};
pub(crate) use topic_failure_alerts::{
    TopicAlertStage, TopicFailureAlert, console_blocked as topic_console_blocked,
};
pub(crate) use turn_failure_guard::NoticeVoice;

use crate::{
    config::{CodexConfig, SearchMode},
    models::{SessionKey, SessionRecord, TurnRequest, UserRecord, UserRole},
};

pub const INSTANCE_LOCK_LOST_ERROR: &str = "Telecodex database instance lock was lost";

/// Core M4: retained returns from outside this Gateway (see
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

/// The history the way back from the new core once prepared for a topic's
/// session. Nothing writes it any more; an older store keeps its rows, and a
/// bundle that carries them is restored whole.
pub(crate) const ENGINE_FLAG_HISTORY: &str = "CREATE TABLE IF NOT EXISTS engine_flag_history(
    handover TEXT NOT NULL, session_id INTEGER NOT NULL, chat_id INTEGER NOT NULL, thread_id INTEGER NOT NULL,
    text TEXT NOT NULL, turns TEXT NOT NULL, state TEXT NOT NULL, carried_turn INTEGER, consumed_turn INTEGER,
    seed TEXT, updated_at TEXT NOT NULL, PRIMARY KEY(handover, session_id))";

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
        Self::open_with_external_bot(db_path, admin_ids, defaults, None)
    }

    pub(crate) fn open_with_external_bot(
        db_path: &Path,
        admin_ids: &[i64],
        defaults: &SessionDefaults,
        external_bot_id: Option<i64>,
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
        store.init_new_topic_harness()?;
        store.init_tribu()?;
        store.init_interactions()?;
        store.init_interaction()?;
        store.init_artifacts()?;
        store.init_topic_publications()?;
        store.init_native_recovery()?;
        store.init_codex_project_lineage()?;
        store.init_voice()?;
        store.init_interaction_creation()?;
        store.init_routing()?;
        store.init_session_requests()?;
        store.init_retired_tables()?;
        store.init_workflows()?;
        store.init_workflow_returns()?;
        store.init_delivery_audiences()?;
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
        let recovered = store.recover_interrupted_turns()?;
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

    fn recover_interrupted_turns(&self) -> Result<InterruptedTurnRecovery> {
        // The instance lock is already exclusively ours. Its stale threshold
        // selects ownership, not the age of work left by the departed owner.
        let now = now_string();
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let locals = {
            let mut q = tx.prepare("SELECT id FROM turns WHERE status='running'")?;
            q.query_map([], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let interrupted_turns = tx.execute(
            "UPDATE turns SET status='failed',
             assistant_text=COALESCE(assistant_text, 'Listener restarted before local collection completed. Native execution and delivery remain unconfirmed; inspect the original before retrying.'),
             completed_at=?1 WHERE status='running'",
            params![&now],
        )?;
        let busy_sessions = tx.execute(
            "UPDATE sessions SET busy=0,updated_at=?1 WHERE busy!=0",
            params![&now],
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

    /// Core M4: the update went to the engine flag's ingress journal for the
    /// conversation's entry. It was never exposed to a native session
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

    pub fn save_bot_state(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO bot_state(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn get_user(&self, tg_user_id: i64) -> Result<Option<UserRecord>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(
            "SELECT tg_user_id, allowed FROM users WHERE tg_user_id = ?1",
            params![tg_user_id],
            |row| {
                Ok(UserRecord {
                    tg_user_id: row.get(0)?,
                    allowed: row.get::<_, i64>(1)? != 0,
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
    /// session of the Gateway it has or had, or empty when it never had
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

    #[cfg(test)]
    pub fn record_turn_started(&self, session_id: i64, request: &TurnRequest) -> Result<i64> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let id = record_turn_started_on(&tx, session_id, request, None)?;
        tx.commit()?;
        Ok(id)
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
        cwd: normalize_path(PathBuf::from(row.get::<_, String>(6)?)),
        model: row.get(7)?,
        reasoning_effort: row.get(8)?,
        session_prompt: row.get(9)?,
        sandbox_mode: row.get(10)?,
        approval_policy: row.get(11)?,
        search_mode: match search_mode.as_str() {
            "live" => SearchMode::Live,
            "cached" => SearchMode::Cached,
            _ => SearchMode::Disabled,
        },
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
        // The Gateway's deserialized duplicate produces these exact bytes.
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

        let session = store
            .ensure_session(SessionKey::new(1, Some(10)), 100, &defaults())
            .unwrap();
        assert_eq!(session.key.thread_id, 10);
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
            review_mode: None,
        };
        let turn_id = store.record_turn_started(session.id, &request).unwrap();
        store.set_session_busy(session.key, true).unwrap();
        drop(store);
        mark_turn_and_session_stale(tmp.path(), turn_id, session.key);

        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let session = store.get_session(session.key).unwrap().unwrap();

        assert!(!session.busy);
        assert_eq!(store.turn_status(turn_id), "failed");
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
            review_mode: None,
        };
        let turn_id = store.record_turn_started(session.id, &request).unwrap();
        store.set_session_busy(session.key, true).unwrap();
        drop(store);

        let store = Store::open(tmp.path(), &[100], &defaults()).unwrap();
        let session = store.get_session(session.key).unwrap().unwrap();

        assert!(!session.busy);
        assert_eq!(store.turn_status(turn_id), "failed");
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
}
