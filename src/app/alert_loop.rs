//! The Gateway's alerts: what goes wrong here is told to the human through
//! the Alerts service, and to the daimon in its general conversation. It is a
//! loop of its own, with its own clock and configuration (`[alerts]`): the
//! recovery of goals and quota (`goal_recovery`), which belongs to the old
//! engine, may be off or absent and nothing here changes.
use super::*;

pub(super) async fn run(app: App) {
    let config = &app.shared.config;
    let service = config.alert_service();
    let human = config.interaction.as_ref().map(|cfg| cfg.human_id);
    // The incidents of the old engine's own goals, while it recovers them.
    let goals = config.goal_recovery.enabled && config.codex.shared_app_server;
    if human.is_none() && !(goals && service.is_some()) {
        return;
    }
    let mut unopened = None;
    let mut untold_clips = Default::default();
    let mut interval = tokio::time::interval(config.alert_interval());
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let identity_fault = async {
            match &config.identity_prompt {
                Some(identity) => identity.fault_changed().await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            _=app.shared.shutdown.cancelled()=>return,
            _=app.shared.alerts_wakeup.notified()=>{},
            _=identity_fault=>{},
            _=interval.tick()=>{},
        }
        if let Some(human) = human {
            // An invalid standing identity is loud (#1602).
            if super::identity_alerts::run(&app, human, service)
                .await
                .is_err()
            {
                tracing::warn!("Standing identity alerts remain pending");
            }
            // Repeatedly failing topics raise one incident and tell the human once.
            tell_failing_topics(&app, human, service);
            // With the old engine off: nobody opens the topics that wait.
            if super::unopened::run(&app, human, service, &mut unopened)
                .await
                .is_err()
            {
                tracing::warn!("What waits with nobody to open it is not told yet");
            }
            // The daimon itself is told in its general conversation.
            if super::topic_failure_alerts::run(&app, human).await.is_err() {
                tracing::warn!("Topic failure alerts to the general remain pending");
            }
            // Each conversation is told of a clip that could not reach it.
            if let Err(error) = super::voice_told::run(&app, human, &mut untold_clips) {
                tracing::warn!("Failed voice messages are not told yet: {error:#}");
            }
        }
        if let Some(service) = service
            && publish_alerts(&app, service, goals).await.is_err()
        {
            tracing::warn!("Alerts acceptance unavailable; immutable projection retained");
        }
    }
}

/// The failure notices and all-clears of the human's topics, in the configured
/// language, each in its own thread.
pub(super) fn tell_failing_topics(
    app: &App,
    human: i64,
    alerts: Option<&crate::config::GoalRecoveryAlerts>,
) {
    let shared = &app.shared;
    let voice = crate::store::NoticeVoice {
        spanish: matches!(
            shared.config.telegram.human_request_language,
            crate::config::HumanRequestLanguage::Es
        ),
        general: shared.config.interaction.as_ref().map(|cfg| cfg.entry()),
        general_projected: shared
            .config
            .interaction
            .as_ref()
            .is_some_and(|cfg| super::topic_publications::enabled(shared, cfg.entry(), human)),
    };
    let now = Utc::now().timestamp();
    match shared
        .store
        .turn_failure_guard_prepare(human, alerts, now, &voice)
    {
        Ok(noticed) => {
            for key in noticed {
                super::topic_publications::wake(shared.clone(), key);
            }
        }
        Err(_) => tracing::warn!("Topic turn-failure observation remains pending"),
    }
}

async fn publish_alerts(
    app: &App,
    settings: &crate::config::GoalRecoveryAlerts,
    goals: bool,
) -> Result<()> {
    if goals {
        app.shared.store.goal_recovery_alerts_prepare(settings)?;
    }
    // Mail that stays untaken shares the same Alerts adapter and outbox.
    if let Some(cfg) = app.shared.config.interaction.as_ref()
        && cfg.mailbox_observation()
        && cfg.human_id == settings.human_id
    {
        app.shared.store.mailbox_alerts_prepare(
            settings,
            cfg.human_id,
            cfg.entry(),
            Utc::now().timestamp_millis(),
        )?;
    }
    // A Messaging lane that reads a moved inbox or stops offering retained
    // mail raises one incident through the same outbox.
    if let Some(cfg) = app.shared.config.interaction.as_ref()
        && cfg.human_id == settings.human_id
    {
        app.shared.store.heartbeat_lane_alerts_prepare(
            settings,
            cfg.human_id,
            cfg.entry(),
            super::heartbeat::mailbox_source(cfg).as_ref(),
            Utc::now().timestamp_millis(),
        )?;
    }
    // Voice messages cannot be written down on this host: one incident, whoever
    // saw it, this Gateway or an entry of the core; and where the entry of the
    // general told it already, it is not told here.
    if let Some(since) = app.shared.engine_flag.transcriber_broken()? {
        (app.shared.store).transcriber_alert(since, settings, Utc::now().timestamp())?;
    }
    // One projection the service refuses does not hold the ones behind it.
    let until = tokio::time::Instant::now() + Duration::from_secs(32);
    let mut accepted = 0;
    let mut refused = Ok(());
    for payload in app.shared.store.goal_recovery_alerts_due(settings)? {
        if app.shared.shutdown.is_cancelled() {
            return Ok(());
        }
        if accepted == 4 || tokio::time::Instant::now() >= until {
            break;
        }
        match publish_alert(app, settings, &payload).await {
            Ok(()) => accepted += 1,
            Err(error) => {
                tracing::warn!(
                    incident = payload["incident_id"].as_str(),
                    problem_code = payload["problem_code"].as_str(),
                    "Alert not accepted: {error:#}"
                );
                refused = Err(error);
            }
        }
    }
    refused
}

async fn publish_alert(
    app: &App,
    settings: &crate::config::GoalRecoveryAlerts,
    payload: &serde_json::Value,
) -> Result<()> {
    use std::process::Stdio;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let input = serde_json::to_vec(payload)?;
    anyhow::ensure!(input.len() <= 16384, "Safe alert projection exceeded bound");
    let mut child = tokio::process::Command::new(&settings.command[0])
        .args(&settings.command[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdin = child
        .stdin
        .take()
        .context("Alert adapter input unavailable")?;
    let stdout = child
        .stdout
        .take()
        .context("Alert adapter output unavailable")?;
    let observed: Result<serde_json::Value> = tokio::time::timeout(Duration::from_secs(8), async {
        stdin.write_all(&input).await?;
        drop(stdin);
        let mut raw = Vec::new();
        stdout.take(32769).read_to_end(&mut raw).await?;
        anyhow::ensure!(raw.len() <= 32768, "Alert adapter response exceeded bound");
        anyhow::ensure!(
            child.wait().await?.success(),
            "Alert adapter acceptance unavailable"
        );
        Ok(serde_json::from_slice(&raw)?)
    })
    .await
    .context("Alert adapter deadline exceeded")?;
    // One deadline includes stdin, response and process exit. Upserts may replay exact content;
    // native goal writes and Telegram delivery claims never use this path.
    app.shared
        .store
        .goal_recovery_alert_accepted(payload, &observed?)
}
