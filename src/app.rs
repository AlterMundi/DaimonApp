use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use tokio::{
    sync::{Mutex, mpsc},
    time::sleep,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[cfg(unix)]
mod acceptance_reactions;
mod activity_telegram;
mod alert_loop;
mod artifact_outputs;
mod backend;
#[cfg(unix)]
mod control_places;
mod conversation_inputs;
mod conversation_requests;
#[cfg(unix)]
mod delivery;
mod dialogue;
mod execution_status;
mod forum;
mod general;
mod goal_inspection;
mod heartbeat;
mod identity_alerts;
mod io;
mod matrix;
mod new_core;
mod new_core_controller;
mod presentation;
#[cfg(target_os = "linux")]
mod private_projection;
#[cfg(not(target_os = "linux"))]
mod private_projection {
    use super::*;
    pub(super) async fn tool(
        _app: &App,
        _key: SessionKey,
        _human: i64,
        _request: &crate::execution::ToolInvocation,
        _args: serde_json::Value,
        _closed: &CancellationToken,
        _purpose: crate::interaction::OwnerActionPurpose,
    ) -> Result<serde_json::Value> {
        bail!("Fixed owner action requires the configured Linux owner")
    }
    pub(super) fn heartbeat_hints(_config: &crate::interaction::InteractionConfig) -> String {
        String::new()
    }
    pub(super) fn compact_heartbeat_hints(
        _config: &crate::interaction::InteractionConfig,
    ) -> String {
        String::new()
    }
}
mod routing;
mod session_archive;
mod session_requests;
mod stop_all;
mod stopping;
#[cfg(unix)]
mod supervision;
mod support;
mod telegram_ingress;
mod topic_failure_alerts;
mod topic_publications;
mod tribu;
mod unopened;
mod voice;
mod voice_told;
mod workflows;

use crate::{
    codex::CodexRunner,
    config::Config,
    models::SessionKey,
    render::{render_markdown_to_html, split_text},
    store::{INSTANCE_LOCK_LOST_ERROR, SessionDefaults, Store},
    telegram::{SendMessage, TelegramClient, TelegramError, normalize_command},
};

use self::support::*;

/// A future built on the heap, in this frame and not in its caller's. An async
/// function with many branches otherwise keeps room for the future of every
/// branch in its own poll frame, in a debug build also when it is boxed there.
#[inline(never)]
fn boxed<F: std::future::Future>(future: impl FnOnce() -> F) -> std::pin::Pin<Box<F>> {
    Box::pin(future())
}

#[derive(Clone)]
pub struct App {
    shared: Arc<AppShared>,
}

struct AppShared {
    heartbeat_loop: StdMutex<Option<tokio::task::AbortHandle>>,
    heartbeat_loop_started_at: std::sync::atomic::AtomicI64,
    heartbeat_owner_held: std::sync::atomic::AtomicBool,
    alerts_wakeup: tokio::sync::Notify,
    config: Config,
    store: Store,
    telegram: TelegramClient,
    telegram_dispatchers: telegram_ingress::Dispatchers,
    codex: CodexRunner,
    bot_id: i64,
    bot_metadata: StdMutex<Option<crate::telegram::User>>,
    voice_preparations: Arc<tokio::sync::Semaphore>,
    voice_shutdown: CancellationToken,
    session_defaults: SessionDefaults,
    conversation_ingress: Mutex<()>,
    matrix_foreground_runs:
        StdMutex<HashMap<String, (crate::interaction::ForegroundEngine, CancellationToken)>>,
    /// The engine flag (core M4): every entry point resolves the owning
    /// engine of a conversation here before it accepts anything.
    engine_flag: Arc<crate::engine_flag::EngineFlag>,
    shutdown: CancellationToken,
}

tokio::task_local! {
    static HUMAN_UPDATE_ID: i64;
}

impl AppShared {
    fn bot_username(&self) -> Option<String> {
        self.bot_metadata
            .lock()
            .expect("bot metadata lock poisoned")
            .as_ref()
            .and_then(|bot| bot.username.clone())
    }
}

impl App {
    const BACKGROUND_MAINTENANCE_INTERVAL_SECONDS: u64 = 60;

    pub async fn bootstrap(config: Config) -> Result<Self> {
        let session_defaults = SessionDefaults::from(&config.codex);
        let external_bot_id = config
            .telegram
            .external_bot_id
            .filter(|_| config.telegram.enabled && config.telegram.external_polling);
        let store = Store::open_with_external_bot(
            &config.db_path,
            &config.startup_admin_ids,
            &session_defaults,
            external_bot_id,
        )?;
        // A configured cold entry needs only owned metadata, never a priming turn.
        if let Some(profile) = &config.interaction {
            if !store
                .get_user(profile.human_id)?
                .is_some_and(|user| user.allowed)
            {
                bail!("Configured Interaction owner is not authorized");
            }
            if store.get_session(profile.entry())?.is_some() {
                if store.session_creator(profile.entry())? != profile.human_id {
                    bail!("Configured Interaction entry belongs to another owner");
                }
            } else {
                store.ensure_session(profile.entry(), profile.human_id, &session_defaults)?;
            }
            // Topics first seen from now on take the owner's new-topic harness,
            // or another available one while its provider is exhausted.
            if let Some(policy) = crate::store::NewTopicPolicy::from_config(profile) {
                store.set_new_topic_policy(policy)?;
            }
            // A topic recorded on a harness never falls back to Codex: its
            // direct worker must still be configured.
            for harness in store.recorded_new_topic_harnesses(profile)? {
                let engine = crate::interaction::ForegroundEngine::for_harness(harness);
                anyhow::ensure!(
                    engine
                        .and_then(|engine| profile.foreground(engine))
                        .is_some_and(|worker| worker.interaction_direct),
                    "Topics recorded on {} by interaction.new_topic_harness need its interaction-direct worker",
                    harness.name()
                );
            }
            // A general that never ran here has no thread, and the app reads
            // and speaks its answers on one: it receives a stable anchor, once.
            // A thread from before the new core stays as it is.
            store.general_binding_anchor(profile.entry())?;
            // Close out fallbacks still active from before the retirement
            // before any worker starts; a busy one waits for the delivery pass.
            match store.close_out_provider_fallbacks() {
                Ok(closed) if !closed.is_empty() => tracing::info!(
                    ?closed,
                    "Retired provider fallbacks returned to their native harness at startup"
                ),
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(%error, "Provider fallback close-out waits for the delivery pass")
                }
            }
        }
        let (telegram, me) = telegram_ingress::connect(&config, &store).await?;
        store.topic_projection_entry_selection(config.interaction.as_ref())?;
        let codex = CodexRunner::new(config.codex.binary.clone())
            .with_shared_app_server(config.codex.shared_app_server)
            .with_session_profiles(config.codex.session_profiles.clone())
            .with_home_publisher(config.codex.home_publisher.clone())
            .with_standing_identity(config.identity_prompt.clone())
            .with_turns_refused(true);

        // A configured external ID selects the journal; names and topic
        // presentation come from the last verified metadata.
        let bot_id = if config.telegram.enabled && config.telegram.external_polling {
            config
                .telegram
                .external_bot_id
                .or_else(|| me.as_ref().map(|bot| bot.id))
        } else {
            me.as_ref().map(|bot| bot.id)
        }
        .unwrap_or(0);
        let engine_flag = Arc::new(crate::engine_flag::EngineFlag::open(
            config.engine_flag.as_ref(),
        )?);
        engine_flag.name_store(&config.db_path)?;
        store.set_engine_flag(engine_flag.clone())?;
        Ok(Self {
            shared: Arc::new(AppShared {
                heartbeat_loop: StdMutex::new(None),
                heartbeat_loop_started_at: std::sync::atomic::AtomicI64::new(0),
                heartbeat_owner_held: std::sync::atomic::AtomicBool::new(false),
                alerts_wakeup: tokio::sync::Notify::new(),
                config,
                store,
                telegram,
                telegram_dispatchers: Default::default(),
                codex,
                bot_id,
                bot_metadata: StdMutex::new(me),
                voice_preparations: Arc::new(tokio::sync::Semaphore::new(2)),
                voice_shutdown: CancellationToken::new(),
                session_defaults,
                conversation_ingress: Mutex::new(()),
                engine_flag,
                matrix_foreground_runs: StdMutex::new(HashMap::new()),
                shutdown: CancellationToken::new(),
            }),
        })
    }

    pub async fn run(
        self,
        os_shutdown: impl std::future::Future<Output = ()>,
        #[cfg(unix)] inherited_owner: Option<tokio::net::UnixListener>,
    ) -> Result<()> {
        let owner_shutdown = self.shared.shutdown.clone();
        let shutdown = async move {
            tokio::select! {
                _ = os_shutdown => {}
                _ = owner_shutdown.cancelled() => {}
            }
        };
        tokio::pin!(shutdown);
        self.start_gateway(
            #[cfg(unix)]
            inherited_owner,
        )
        .await?;
        let telegram = (self.shared.telegram.is_available()
            && !self.shared.config.telegram.external_polling)
            .then(|| self.clone());
        if let Some(adapter) = telegram {
            if let Err(error) = adapter.run_telegram_ingress(shutdown.as_mut()).await {
                if self.shared.config.interaction.is_none() {
                    return Err(error);
                }
                tracing::error!(
                    "Telegram ingress stopped; DaimonGateway remains available: {error:#}"
                );
                shutdown.await;
            }
        } else {
            tracing::info!("DaimonGateway running without embedded Telegram ingress");
            shutdown.await;
        }
        Ok(())
    }

    async fn start_gateway(
        &self,
        #[cfg(unix)] inherited_owner: Option<tokio::net::UnixListener>,
    ) -> Result<()> {
        artifact_outputs::recover(self.shared.clone())?;
        tribu::start(self.clone()).await?;
        stopping::start_control_socket(
            self.clone(),
            #[cfg(unix)]
            inherited_owner,
        )
        .await?;
        if self.shared.engine_flag.enabled() {
            tokio::spawn(telegram_ingress::engine_flag_loop(self.clone()));
        }
        let alerts_app = self.clone();
        tokio::spawn(async move {
            alert_loop::run(alerts_app).await;
        });
        #[cfg(unix)]
        tokio::spawn(supervision::run(self.clone()));
        let heartbeat_app = self.clone();
        let heartbeat_loop = tokio::spawn(async move {
            heartbeat_app.run_instance_heartbeat_loop().await;
        });
        *self
            .shared
            .heartbeat_loop
            .lock()
            .expect("heartbeat loop mutex poisoned") = Some(heartbeat_loop.abort_handle());

        Ok(())
    }

    async fn run_instance_heartbeat_loop(&self) {
        self.shared.heartbeat_loop_started_at.store(
            Utc::now().timestamp_millis(),
            std::sync::atomic::Ordering::Release,
        );
        crate::backend::run(
            self,
            &self.shared.shutdown,
            Duration::from_secs((Self::BACKGROUND_MAINTENANCE_INTERVAL_SECONDS / 2).max(1)),
        )
        .await;
    }

    async fn notify_primary_user(&self, text: &str) {
        if !self.shared.config.telegram.enabled
            || !self.shared.config.telegram.lifecycle_notifications
        {
            return;
        }
        let Some(user_id) = self.shared.config.startup_admin_ids.first().copied() else {
            return;
        };
        if let Err(error) = self.send_status(user_id, None, text).await {
            tracing::warn!("failed to notify primary user: {error:#}");
        }
    }

    async fn process_update(&self, update: crate::telegram::Update) -> Result<()> {
        if update.message_reaction.is_some() {
            // Receipt only: no inferred topic, ACL grant, native input or reply.
            // Telegram may deliver already queued events after capture is disabled.
            tracing::debug!("Telegram reaction event retained in the ingress journal");
            return Ok(());
        }
        let Some(message) = update.message else {
            return Ok(());
        };
        let Some(from) = &message.from else {
            return Ok(());
        };
        if from.is_bot {
            return Ok(());
        }

        let user = self.shared.store.get_user(from.id)?;
        let Some(user) = user.filter(|user| user.allowed) else {
            self.shared.store.audit(
                Some(from.id),
                "access_denied",
                serde_json::json!({
                    "chat_id": message.chat.id,
                    "thread_id": message.message_thread_id,
                }),
            )?;
            return Ok(());
        };

        let topic_key = SessionKey::new(message.chat.id, message.message_thread_id);
        let evidence = serde_json::json!({"kind":"telegram_update","update_id":update.update_id,"message_id":message.message_id});
        if let Some(created) = &message.forum_topic_created {
            let mut evidence = evidence;
            evidence["name_implicit"] = serde_json::json!(created.is_name_implicit == Some(true));
            self.ensure_session(topic_key, user.tg_user_id)?;
            let named=self.shared.store.observe_topic(topic_key,Some(&created.name),Some(serde_json::json!({"color":created.icon_color,"custom_emoji_id":created.icon_custom_emoji_id})),Some("open"),evidence)?;
            if named && created.is_name_implicit != Some(true) {
                self.shared
                    .store
                    .set_explicit_session_title(topic_key, &created.name)?;
            }
            self.born_on_the_new_engine(topic_key, user.tg_user_id, &created.name);
            return Ok(());
        }
        Ok(())
    }

    /// A topic the paired human just opened goes to the new core when the
    /// flag takes new topics and somebody opens them (#1778). What they write there waits in the
    /// journal for its entry, which `scripts/topic/open_topic.py` opens. With
    /// this Gateway switched off, or if its owner cannot be recorded now, it is
    /// held, told and alerted like any that sleeps, and goes to the new core
    /// once that takes it (`unopened::run`).
    fn born_on_the_new_engine(&self, key: SessionKey, user: i64, name: &str) {
        let flag = &self.shared.engine_flag;
        let works = || {
            flag.takes_new_topics().unwrap_or_else(|error| {
                tracing::warn!("The new topic waits to be born: {error:#}");
                false
            })
        };
        let takes = self
            .shared
            .config
            .interaction
            .as_ref()
            .is_some_and(|cfg| cfg.human_id == user && unopened::may_be_born(cfg, key))
            && works();
        if takes && let Err(error) = flag.born_there(key, name) {
            tracing::warn!(
                topic = key.thread_id,
                "The new topic waits to be born: {error:#}"
            );
        }
    }

    fn ensure_session(
        &self,
        session_key: SessionKey,
        user_id: i64,
    ) -> Result<crate::models::SessionRecord> {
        self.shared
            .store
            .ensure_session(session_key, user_id, &self.shared.session_defaults)?;
        self.shared
            .store
            .get_session(session_key)?
            .ok_or_else(|| anyhow!("failed to reload ensured session"))
    }
}

pub(crate) fn shutdown_signal() -> impl std::future::Future<Output = ()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut interrupt =
            signal(SignalKind::interrupt()).expect("failed to install SIGINT handler");
        let mut terminate =
            signal(SignalKind::terminate()).expect("failed to install SIGTERM handler");
        async move {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = terminate.recv() => {}
            }
        }
    }
    #[cfg(not(unix))]
    async {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
mod alert_loop_tests;
#[cfg(test)]
mod engine_flag_admission_tests;
#[cfg(test)]
mod tests;
