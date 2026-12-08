//! Repetition breaker: stops a topic whose session keeps sending the same or
//! nearly the same message with no human input in between, whatever the
//! harness or the path the message took (2026-12-08: a blocked native goal
//! re-woke its console every few seconds and burned an account's quota).
//!
//! Observed paths: every completed turn (all harnesses, goal rounds and
//! continuations included) and every console reply projected outside a turn.
//! On the trip Gateway interrupts the running turn, stops the topic's goal
//! through the harness's own control, withholds automatic rounds and
//! duplicate forwarding in that topic, records a durable incident (Alerts
//! when configured) and tells the human once. Their next message in the topic
//! resolves it. Other topics are untouched. See docs/silence-supervision.md.
use super::*;
use crate::interaction::ForegroundEngine;
use crate::repetition::RepetitionPolicy;
use crate::store::{RepetitionIncident, RepetitionVerdict};
use serde_json::{Value, json};

/// Turns observed per pass at most.
const SCAN_BATCH: usize = 64;

pub(super) fn settings(shared: &AppShared) -> Option<(i64, RepetitionPolicy)> {
    let cfg = shared.config.interaction.as_ref()?;
    cfg.repetition_guard
        .enabled
        .then(|| (cfg.human_id, cfg.repetition_guard.policy()))
}

/// Whether automatic rounds into this topic are withheld by an open incident.
pub(super) fn held(shared: &AppShared, key: SessionKey) -> bool {
    let Some((human, _)) = settings(shared) else {
        return false;
    };
    shared
        .store
        .repetition_open(key, human)
        .is_ok_and(|open| open.is_some())
}

/// Whether a model-authored publication repeats the open incident's loop.
pub(super) fn duplicate(shared: &AppShared, key: SessionKey, text: &str) -> bool {
    let Some((human, policy)) = settings(shared) else {
        return false;
    };
    shared
        .store
        .repetition_duplicate(key, human, text, &policy)
        .is_ok_and(|open| open.is_some())
}

/// The plain-language notice the human reads once per incident.
pub(super) fn notice_text(spanish: bool) -> &'static str {
    if spanish {
        "Frené esta sesión porque estaba repitiendo el mismo mensaje una y otra vez sin avanzar. Corté su ciclo automático. Tu próximo mensaje la retoma normalmente."
    } else {
        "I stopped this session because it kept repeating the same message without making progress. Its automatic loop is stopped. Your next message resumes it normally."
    }
}

fn spanish(shared: &AppShared) -> bool {
    matches!(
        shared.config.telegram.human_request_language,
        crate::config::HumanRequestLanguage::Es
    )
}

/// The topic's harness, resolved like the session goal control does.
fn engine(shared: &AppShared, key: SessionKey) -> Option<ForegroundEngine> {
    if super::goals::general_codex_goal(shared, key) {
        None
    } else if super::general::claude(shared, key).is_some() {
        Some(ForegroundEngine::Claude)
    } else {
        super::routing::portable_topic(shared, key).map(|(engine, _)| engine)
    }
}

/// A console reply about to be forwarded outside a Gateway turn. Returns the
/// control's reply when it must not be published: the forwarder then
/// advances past it and, with `stop_console`, interrupts its console and
/// clears the native goal.
pub(super) fn observe_console(
    app: &App,
    key: SessionKey,
    human: i64,
    source: &str,
    text: &str,
) -> Option<Value> {
    let (_, policy) = settings(&app.shared)?;
    let verdict = match app.shared.store.repetition_observe(
        key,
        human,
        &format!("console:{source}"),
        "claude_console",
        text,
        Utc::now().timestamp_millis(),
        false,
        &policy,
    ) {
        Ok(verdict) => verdict,
        Err(error) => {
            // Fail open on bookkeeping only: a store error never hides output.
            tracing::warn!(%error, "Repetition observation unavailable");
            return None;
        }
    };
    let incident = match verdict {
        RepetitionVerdict::Pass { .. } => return None,
        RepetitionVerdict::Tripped(incident) => {
            trip(app, incident.clone());
            incident
        }
        RepetitionVerdict::Suppressed(incident) => incident,
    };
    Some(
        json!({"queued": false, "suppressed": "repetition", "incident": incident.id,
        "stop_console": incident.resolved_at.is_none()}),
    )
}

/// Owner control: the console forwarder reports its native stop.
pub(super) fn console_stop_receipt(app: &App, selected: &str) -> Result<Value> {
    let fields: Vec<&str> = selected.split_whitespace().collect();
    let [chat, thread, incident, outcome] = fields.as_slice() else {
        bail!("Expected topics console-stop CHAT THREAD INCIDENT OUTCOME");
    };
    anyhow::ensure!(
        Uuid::parse_str(incident).is_ok(),
        "Repetition incident must be a UUID"
    );
    anyhow::ensure!(
        !outcome.is_empty()
            && outcome.len() <= 64
            && outcome
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
        "Console stop outcome must be a plain code"
    );
    let key = SessionKey::new(chat.parse()?, Some(thread.parse()?));
    let failed = *outcome != "stopped";
    let updated = app
        .shared
        .store
        .repetition_record_stop(incident, "claude_console", outcome, failed)?
        .filter(|i| i.key() == key)
        .context("Unknown repetition incident for this topic")?;
    if failed {
        tracing::error!(
            incident = updated.id,
            topic = key.thread_id,
            outcome,
            "Repetition breaker: console stop failed; duplicates stay withheld"
        );
        alert(app, &updated, true);
    }
    Ok(json!({"incident": updated.id, "recorded": outcome}))
}

fn alert(app: &App, incident: &RepetitionIncident, failed: bool) {
    if let Some(settings) = app.shared.config.goal_recovery.alerts.as_ref()
        && settings.human_id == incident.human_id
        && let Err(error) = app
            .shared
            .store
            .repetition_alert(incident, settings, failed)
    {
        tracing::warn!(%error, "Repetition alert not queued");
    }
}

/// Stop the loop for real, through each harness's supported control, then
/// tell the human once. Runs as its own task: a control may take seconds.
pub(super) fn trip(app: &App, incident: RepetitionIncident) {
    tracing::error!(
        incident = incident.id,
        topic = incident.thread_id,
        producer = incident.producer,
        repeats = incident.repeats,
        "Repetition breaker: session repeated itself; stopping its loop"
    );
    let app = app.clone();
    tokio::spawn(async move {
        let key = incident.key();
        let human = incident.human_id;
        let store = &app.shared.store;
        let mut failed = false;
        let mut record = |control: &str, outcome: &str, bad: bool| {
            failed |= bad;
            if let Err(error) = store.repetition_record_stop(&incident.id, control, outcome, bad) {
                tracing::warn!(%error, control, "Repetition stop receipt not retained");
            }
        };
        // Free the topic: the same scoped interruption as /interrupt there.
        let interrupted = app.interrupt_session(key).await;
        record(
            "turn_interrupt",
            if interrupted {
                "requested"
            } else {
                "no_running_turn"
            },
            false,
        );
        match engine(&app.shared, key) {
            None => match super::goals::session_control(&app, key, human, "status", None).await {
                Ok(view) if view["goal"]["status"] == "active" => {
                    match super::goals::session_control(&app, key, human, "pause", None).await {
                        Ok(_) => record("codex_goal", "paused", false),
                        Err(error) => {
                            tracing::warn!(%error, "Repetition breaker: Codex goal pause failed");
                            record("codex_goal", "pause_failed", true);
                        }
                    }
                }
                Ok(_) => record("codex_goal", "no_active_goal", false),
                Err(error) => {
                    tracing::warn!(%error, "Repetition breaker: Codex goal unreadable");
                    record("codex_goal", "status_unavailable", true);
                }
            },
            // The console's own forwarder interrupts it and clears the native
            // goal when Gateway withholds its next duplicate (its turn, if
            // any, was interrupted above).
            Some(ForegroundEngine::Claude) => {
                record("claude_console", "awaiting_forwarder", false);
            }
            Some(_) => match store.gateway_goal(key, human) {
                Ok(Some(goal)) if goal["status"] == "active" => match store.gateway_goal_status(
                    key,
                    human,
                    "paused",
                    Some("Paused by the repetition breaker"),
                ) {
                    Ok(_) => record("gateway_goal", "paused", false),
                    Err(_) => record("gateway_goal", "pause_failed", true),
                },
                Ok(_) => record("gateway_goal", "no_active_goal", false),
                Err(_) => record("gateway_goal", "unreadable", true),
            },
        }
        let current = store
            .repetition_open(key, human)
            .ok()
            .flatten()
            .filter(|open| open.id == incident.id)
            .unwrap_or(incident);
        alert(&app, &current, failed);
        if store.repetition_notice_claim(&current.id).unwrap_or(false) {
            super::routing::notice_topic(
                app.shared.clone(),
                key,
                notice_text(spanish(&app.shared)).to_owned(),
            );
        }
    });
}

/// One pass over newly completed turns.
pub(super) fn pass(app: &App) -> Result<usize> {
    let Some((human, policy)) = settings(&app.shared) else {
        return Ok(0);
    };
    let mut tripped = 0;
    for observed in app
        .shared
        .store
        .repetition_scan_turns(human, &policy, SCAN_BATCH)?
    {
        if let RepetitionVerdict::Tripped(incident) = observed.verdict {
            tracing::info!(
                turn = observed.turn,
                harness = observed.harness,
                "Repetition breaker tripped by a completed turn"
            );
            trip(app, incident);
            tripped += 1;
        }
    }
    Ok(tripped)
}

pub(super) async fn run(app: App) {
    if settings(&app.shared).is_none() {
        return;
    }
    let seconds = app
        .shared
        .config
        .interaction
        .as_ref()
        .map_or(2, |cfg| cfg.supervision.interval_seconds.clamp(1, 30));
    let mut interval = tokio::time::interval(Duration::from_secs(seconds));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = app.shared.shutdown.cancelled() => return,
            _ = interval.tick() => {},
        }
        if let Err(error) = pass(&app) {
            tracing::warn!(%error, "Repetition observation pass incomplete; it retries");
        }
    }
}

/// Owner control: 'input repetition list|close TOPIC'.
pub(super) fn command(app: &App, args: &str) -> Result<Value> {
    let mut words = args.split_whitespace();
    match (words.next(), words.next(), words.next()) {
        (Some("list"), None, None) => Ok(json!({
            "kind": "repetition_incidents",
            "incidents": app.shared.store.repetition_incidents(true)?,
        })),
        (Some("close"), Some(topic), None) => {
            let cfg = super::routing::profile(&app.shared)?;
            let thread = topic.trim_start_matches('t').parse::<i64>()?;
            let key = SessionKey::new(cfg.chat_id, Some(thread));
            let closed = app.shared.store.repetition_close(key, "owner_closed")?;
            Ok(json!({"kind": "repetition_incident_closed", "incident": closed}))
        }
        _ => bail!("Use input repetition list|close TOPIC"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    /// Paraphrased from the 2026-12-08 console loop; no private text.
    const LOOP: [&str; 4] = [
        "Still waiting for your message and nothing is running. What is left depends on a message from you, other people or the freeze being lifted.",
        "Still waiting for your message and nothing is running. What is left depends on a message from you, other people or you lifting the freeze.",
        "Still waiting for your message. Nothing is running and what is left depends on a message from you, other people or the freeze being lifted.",
        "Still waiting for your message and nothing is running. What is left depends on a message from you, other people or the freeze being lifted.",
    ];

    struct Fixture {
        _root: tempfile::TempDir,
        app: App,
        database: std::path::PathBuf,
        key: SessionKey,
    }

    async fn fixture() -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let database = root.path().join("loop.sqlite");
        let config =
            super::super::tests::cold_interaction_config(database.clone(), root.path().into(), 100);
        let app = App::bootstrap(config).await.unwrap();
        let key = SessionKey::new(100, Some(7));
        app.ensure_session(key, 100).unwrap();
        // The first pass fixes the floor: earlier turns are history.
        pass(&app).unwrap();
        Fixture {
            _root: root,
            app,
            database,
            key,
        }
    }

    impl Fixture {
        /// The console forwarder's call, through the real owner control.
        async fn console(&self, text: &str) -> Value {
            let body = base64::engine::general_purpose::STANDARD.encode(text);
            let source = Uuid::new_v4();
            super::super::stopping::command(
                &self.app,
                100,
                &format!(
                    "topics console-output {} {} {source} {body}",
                    self.key.chat_id, self.key.thread_id
                ),
                None,
            )
            .await
            .unwrap()
        }

        /// A Telegram message the paired human writes in the topic now.
        fn human_writes(&self, update: i64) {
            let conn = rusqlite::Connection::open(&self.database).unwrap();
            let payload = json!({"update_id":update,"message":{"date":Utc::now().timestamp() + 1,
                "message_id":update,"message_thread_id":self.key.thread_id,
                "from":{"id":100,"is_bot":false,"first_name":"Human"},
                "chat":{"id":self.key.chat_id,"type":"supergroup"},"text":"Back to work"}});
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at) VALUES(?1,?2,'handled','fixture',?3)",
                rusqlite::params![update, payload.to_string(), Utc::now().to_rfc3339()],
            )
            .unwrap();
        }

        /// A completed automatic round (a goal continuation) in the topic.
        fn round(&self, text: &str) -> i64 {
            let store = &self.app.shared.store;
            let session = store.get_session(self.key).unwrap().unwrap();
            let request = crate::models::TurnRequest {
                session_key: self.key,
                from_user_id: 100,
                prompt: "[Gateway goal, round] continue".into(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            };
            let id = store.record_turn_started(session.id, &request).unwrap();
            store
                .record_turn_finished(id, "completed", Some(text))
                .unwrap();
            id
        }

        /// Wait for the trip task to retain its stop receipts.
        async fn stopped(&self) -> RepetitionIncident {
            for _ in 0..200 {
                let incident = self.app.shared.store.repetition_incidents(true).unwrap();
                if let Some(incident) = incident.into_iter().next()
                    && incident.stops.get("turn_interrupt").is_some()
                    && incident.notice_at.is_some()
                {
                    return incident;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            panic!("the trip retained no stop receipt");
        }
    }

    #[tokio::test]
    async fn the_console_forwarder_path_trips_on_the_third_duplicate_and_a_human_message_resets() {
        let f = fixture().await;
        for text in &LOOP[..2] {
            let reply = f.console(text).await;
            assert!(reply.get("suppressed").is_none(), "{reply}");
        }
        assert!(!held(&f.app.shared, f.key));
        let third = f.console(LOOP[2]).await;
        assert_eq!(third["suppressed"], "repetition");
        assert_eq!(third["queued"], false);
        assert_eq!(third["stop_console"], true);
        let incident = f.stopped().await;
        assert_eq!(third["incident"], incident.id);
        assert_eq!(incident.producer, "claude_console");
        assert_eq!(
            incident.stops["turn_interrupt"]["outcome"],
            "no_running_turn"
        );
        // The topic is held for automatic rounds; other topics are not.
        assert!(held(&f.app.shared, f.key));
        assert!(super::super::silence::automatic_held(&f.app.shared, f.key));
        assert!(!held(&f.app.shared, SessionKey::new(100, Some(8))));
        // Further duplicates are withheld too, and the console is told again.
        let fourth = f.console(LOOP[3]).await;
        assert_eq!(
            (fourth["suppressed"].as_str(), fourth["incident"].as_str()),
            (Some("repetition"), Some(incident.id.as_str()))
        );
        // The forwarder's receipt of a failed native stop is retained (and alerted).
        let receipt = super::super::stopping::command(
            &f.app,
            100,
            &format!("topics console-stop 100 7 {} tmux_unavailable", incident.id),
            None,
        )
        .await
        .unwrap();
        assert_eq!(receipt["recorded"], "tmux_unavailable");
        let listed = command(&f.app, "list").unwrap();
        assert_eq!(
            listed["incidents"][0]["stops"]["claude_console"]["failed"],
            true
        );
        // The human writes: the topic is free and replies flow again.
        f.human_writes(500);
        assert!(!held(&f.app.shared, f.key));
        let after = f.console(LOOP[0]).await;
        assert!(after.get("suppressed").is_none(), "{after}");
    }

    #[tokio::test]
    async fn completed_turns_trip_on_the_third_repeated_round_and_a_human_message_resets() {
        let f = fixture().await;
        f.round(LOOP[0]);
        f.round(LOOP[1]);
        assert_eq!(pass(&f.app).unwrap(), 0);
        assert!(!held(&f.app.shared, f.key));
        f.round(LOOP[2]);
        assert_eq!(pass(&f.app).unwrap(), 1);
        let incident = f.stopped().await;
        assert_eq!(incident.repeats, 3);
        // Cold config routes the topic to Codex; it had no active goal.
        assert_eq!(incident.stops["codex_goal"]["outcome"], "no_active_goal");
        assert!(held(&f.app.shared, f.key));
        assert!(duplicate(&f.app.shared, f.key, LOOP[3]));
        assert!(!duplicate(
            &f.app.shared,
            f.key,
            "A distinct, useful report."
        ));
        // One incident, one notice: later repeats do not trip again.
        f.round(LOOP[3]);
        assert_eq!(pass(&f.app).unwrap(), 0);
        assert_eq!(
            f.app.shared.store.repetition_incidents(true).unwrap().len(),
            1
        );
        f.human_writes(501);
        assert!(!held(&f.app.shared, f.key));
        assert!(!duplicate(&f.app.shared, f.key, LOOP[3]));
        f.round(LOOP[0]);
        assert_eq!(pass(&f.app).unwrap(), 0);
    }

    #[test]
    fn the_notice_is_short_plain_and_says_the_next_message_resumes() {
        for es in [true, false] {
            let text = notice_text(es);
            assert!(text.chars().count() <= 200, "{text}");
            assert!(!text.contains('_') && !text.contains("Gateway") && !text.contains("goal"));
        }
        assert!(notice_text(true).contains("Tu próximo mensaje la retoma"));
        assert!(notice_text(false).contains("Your next message resumes it"));
    }
}
