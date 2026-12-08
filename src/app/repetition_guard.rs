//! Repetition guard: when a topic keeps sending the same reply, stop every
//! loop it has, hold back the further repeats, tell the paired human once in
//! that topic and raise one Alerts incident. Harness-agnostic and model-free.
//!
//! Detection runs wherever a reply leaves a topic (`observe`). The stop
//! actions run here, outside the reply path, from the shared recovery loop:
//! the Codex native thread goal is cleared, a Gateway goal is cleared, a
//! running Gateway turn of the topic is interrupted with its harness's own
//! interrupt. A persistent Claude console that loops outside any Gateway turn
//! is stopped by its own forwarder (interrupt, then native `/goal clear`),
//! which learns about the episode from the reply it tried to publish.
//! Never a global Stop, never another topic, never a raw owner-socket write.
//! Human input to the topic is always admitted and ends the episode.
//! See docs/repetition-guard.md.
use super::*;
use serde_json::{Value, json};

fn spanish(shared: &AppShared) -> bool {
    matches!(
        shared.config.telegram.human_request_language,
        crate::config::HumanRequestLanguage::Es
    )
}

/// The detection policy, or None when the guard is off or no interaction profile.
pub(super) fn policy(shared: &AppShared) -> Option<crate::repetition::Policy> {
    let cfg = shared.config.interaction.as_ref()?;
    cfg.repetition_guard
        .enabled
        .then(|| cfg.repetition_guard.policy())
}

/// The one short notice of an episode, in the human's language.
pub(super) fn notice_text(spanish: bool, rule: &str) -> &'static str {
    match (spanish, rule == "velocity") {
        (true, false) => {
            "Frené el objetivo de este topic: estaba repitiendo la misma respuesta. Tus mensajes entran normalmente."
        }
        (true, true) => {
            "Frené el objetivo de este topic: se relanzaba sin parar sin que le escribieras. Tus mensajes entran normalmente."
        }
        (false, false) => {
            "I stopped this topic's goal: it kept repeating the same reply. Your messages get through as usual."
        }
        (false, true) => {
            "I stopped this topic's goal: it kept relaunching itself with nobody writing. Your messages get through as usual."
        }
    }
}

/// Observe one outgoing reply of `key`. A new episode wakes the stop actions.
/// Errors never block a reply: the guard then observes nothing.
pub(super) fn observe(
    shared: &AppShared,
    key: SessionKey,
    human: i64,
    source: &str,
    text: &str,
) -> crate::store::RepetitionObservation {
    let Some(policy) = policy(shared) else {
        return Default::default();
    };
    match shared
        .store
        .repetition_observe(key, human, source, text, &policy, Utc::now().timestamp())
    {
        Ok(observation) => {
            if observation.opened.is_some() {
                tracing::warn!(
                    thread_id = key.thread_id,
                    "Repetition guard opened an episode; stopping the topic's loops"
                );
                shared.goal_recovery_wakeup.notify_one();
            }
            observation
        }
        Err(error) => {
            tracing::warn!(%error, "Repetition guard observation unavailable");
            Default::default()
        }
    }
}

/// Run the stop actions of every new episode once. Called by the shared
/// recovery loop, which also publishes the Alerts outbox.
pub(super) async fn run_pending(app: &App) {
    let trips = match app.shared.store.repetition_trips_pending() {
        Ok(trips) => trips,
        Err(error) => {
            tracing::warn!(%error, "Repetition guard episodes unavailable");
            return;
        }
    };
    for trip in trips {
        let receipt = stop_loops(app, &trip).await;
        let alerts = app.shared.config.goal_recovery.alerts.as_ref();
        match app.shared.store.repetition_trip_stopped(
            &trip,
            &receipt,
            notice_text(spanish(&app.shared), &trip.rule),
            alerts,
            Utc::now().timestamp(),
        ) {
            Ok(_) => super::topic_publications::wake(app.shared.clone(), trip.key),
            Err(error) => tracing::warn!(%error, "Repetition guard receipt not retained"),
        }
        if let Err(error) = app.shared.store.audit(
            None,
            "repetition_guard_stop",
            json!({"chat_id":trip.key.chat_id,"thread_id":trip.key.thread_id,"trip":trip.id,
                   "rule":trip.rule,"replies":trip.replies,"stop":receipt}),
        ) {
            tracing::warn!("Repetition guard audit not recorded: {error:#}");
        }
    }
}

/// Stop every loop of this one topic, recording only what was observed.
async fn stop_loops(app: &App, trip: &crate::store::RepetitionTrip) -> Value {
    let key = trip.key;
    let mut receipt = json!({"at":Utc::now().to_rfc3339(),"source":trip.source});
    // A Gateway turn running in this topic: its harness's own interrupt.
    receipt["turn_interrupted"] = json!(app.interrupt_session(key).await);
    let session = app.shared.store.get_session(key).ok().flatten();
    // Codex: the native thread goal.
    if let Some(session) = session.as_ref()
        && let Some(thread) = session.codex_thread_id.as_deref()
    {
        let live = super::goals::control_live(app, session, crate::codex::GoalControl::Clear)
            .await
            .unwrap_or(false);
        let cleared = live || app.shared.codex.clear_goal(thread).await.unwrap_or(false);
        receipt["codex_goal_cleared"] = json!(cleared);
    }
    // Other harnesses: the Gateway goal loop.
    match app.shared.store.gateway_goal(key, trip.human) {
        Ok(Some(_)) => {
            let cleared = app
                .shared
                .store
                .gateway_goal_status(key, trip.human, "cleared", None)
                .is_ok();
            receipt["gateway_goal_cleared"] = json!(cleared);
        }
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "Gateway goal of a looping topic unavailable"),
    }
    // A persistent Claude console: its forwarder interrupts and clears the
    // native goal when its next repeat reaches Gateway (see console-output).
    if trip.source == "console" {
        receipt["claude_console"] = json!("requested");
    }
    super::session_goal::record_guard(&app.shared, key);
    receipt
}

/// The /status line of an open or recent episode of this topic.
pub(super) fn status_line(shared: &AppShared, key: SessionKey) -> Option<String> {
    let trips = shared.store.repetition_trips(Some(key), 1).ok()?;
    let trip = trips.first()?;
    let open = trip["resolved_at"].is_null();
    let spanish = spanish(shared);
    let at = chrono::DateTime::from_timestamp(trip["opened_at"].as_i64()?, 0)?
        .format("%H:%M UTC")
        .to_string();
    let suppressed = trip["suppressed"].as_i64().unwrap_or(0);
    Some(match (spanish, open) {
        (true, true) => format!(
            "Guardia de repetición: activa desde {at}; {suppressed} respuesta(s) repetida(s) retenidas."
        ),
        (true, false) => format!("Guardia de repetición: último corte {at}."),
        (false, true) => format!(
            "Repetition guard: active since {at}; {suppressed} repeated repl(ies) held back."
        ),
        (false, false) => format!("Repetition guard: last stop {at}."),
    })
}

/// Owner control: `topics repetition [TOPIC]` lists episodes;
/// `topics loop-stop CHAT THREAD TRIP PHASE` is the console's native report.
pub(super) fn owner_command(app: &App, args: &str) -> Result<Value> {
    let fields: Vec<&str> = args.split_whitespace().collect();
    match fields.as_slice() {
        ["repetition"] => Ok(json!({"episodes":app.shared.store.repetition_trips(None, 20)?})),
        ["repetition", chat, thread] => {
            let key = SessionKey::new(chat.parse()?, Some(thread.parse()?));
            Ok(json!({"episodes":app.shared.store.repetition_trips(Some(key), 20)?}))
        }
        ["loop-stop", chat, thread, trip, phase] => {
            let key = SessionKey::new(chat.parse()?, Some(thread.parse()?));
            anyhow::ensure!(
                uuid::Uuid::parse_str(trip).is_ok(),
                "Episode must be a UUID"
            );
            let recorded = app.shared.store.repetition_native_stop(key, trip, phase)?;
            Ok(json!({"recorded":recorded}))
        }
        _ => bail!(
            "Expected topics repetition [CHAT THREAD] or topics loop-stop CHAT THREAD TRIP PHASE"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    fn post(text: &str) -> String {
        format!(
            "topics console-output 100 7 {} {}",
            uuid::Uuid::new_v4(),
            base64::engine::general_purpose::STANDARD.encode(text)
        )
    }

    fn raw(db: &tempfile::NamedTempFile) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open(db.path()).unwrap();
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        conn
    }

    fn count(db: &tempfile::NamedTempFile, sql: &str) -> i64 {
        raw(db).query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// A persistent Claude console with an active native goal whose Stop hook
    /// keeps re-continuing it outside any Gateway turn, answering the same
    /// line every few seconds (#Refactor, 2026-12-08).
    #[tokio::test]
    async fn a_console_goal_loop_trips_after_k_is_stopped_once_and_human_input_gets_through() {
        let (mut app, db) = super::super::tests::sample_app();
        let interaction: crate::interaction::InteractionConfig =
            serde_json::from_value(json!({"human_id":100,"chat_id":100,"topic_id":1,
                "targets":[{"topic_id":7,"name":"Work"},{"topic_id":8,"name":"Other"}]}))
            .unwrap();
        {
            let shared = Arc::get_mut(&mut app.shared).unwrap();
            shared.config.interaction = Some(interaction);
            shared.config.telegram.human_request_language = crate::config::HumanRequestLanguage::Es;
        }
        let key = SessionKey::new(100, Some(7));
        let store = &app.shared.store;
        let session = store
            .ensure_session(key, 100, &super::super::tests::sample_defaults())
            .unwrap();
        let local = store
            .record_turn_started(
                session.id,
                &TurnRequest {
                    session_key: key,
                    from_user_id: 100,
                    prompt: "Roadmap".into(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
            )
            .unwrap();
        store
            .record_turn_native_thread(local, "claude-native")
            .unwrap();
        store.topic_projection_register(local, 100, key).unwrap();
        raw(&db)
            .execute(
                "UPDATE turns SET execution_harness='claude',execution_generation=
                  (SELECT generation FROM conversation_entry_generations WHERE session_id=turns.session_id)
                 WHERE id=?1",
                [local],
            )
            .unwrap();
        // The topic also has a Gateway goal loop that must stop.
        store
            .gateway_goal_set(key, 100, "Finish the roadmap", "parent")
            .unwrap();

        let line = "Sigo esperando tu mensaje.";
        let mut replies = Vec::new();
        for _ in 0..5 {
            replies.push(
                super::super::stopping::command(&app, 100, &post(line), None)
                    .await
                    .unwrap(),
            );
        }
        assert_eq!(replies[0]["queued"], true);
        assert_eq!(replies[1]["queued"], true);
        // The third identical reply trips (K=3): retained, not published, and
        // the console's forwarder is told which episode to stop natively.
        for reply in &replies[2..] {
            assert_eq!(reply["queued"], false);
            assert_eq!(reply["suppressed"], true);
            assert!(reply["loop_stop"]["trip"].is_string());
        }
        let trip = replies[2]["loop_stop"]["trip"].as_str().unwrap().to_owned();
        assert_eq!(replies[4]["loop_stop"]["trip"], trip, "One episode");
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM topic_publications WHERE source LIKE 'console:%'"
            ),
            2,
            "Only the replies before the trip were published"
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM topic_repetition_replies WHERE suppressed_by IS NOT NULL AND body IS NOT NULL"
            ),
            3,
            "Suppressed replies stay retained with their text"
        );

        // The stop actions run once: Gateway goal cleared, one notice, one receipt.
        run_pending(&app).await;
        run_pending(&app).await;
        assert!(store.gateway_goal(key, 100).unwrap().is_none());
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM topic_publications WHERE kind='repetition_notice'"
            ),
            1
        );
        let notice: String = raw(&db)
            .query_row(
                "SELECT body FROM topic_publications WHERE kind='repetition_notice'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            notice.starts_with("Frené el objetivo de este topic"),
            "{notice}"
        );
        // The notice is published directly in the topic (no projection opt-in).
        raw(&db)
            .execute(
                "UPDATE topic_publications SET phase='sent' WHERE source LIKE 'console:%'",
                [],
            )
            .unwrap();
        let claimed = store.topic_publication_claim(key, 100).unwrap().unwrap();
        assert_eq!(
            (claimed.kind.as_str(), claimed.direct),
            ("repetition_notice", true)
        );
        store.topic_publication_finish(claimed.id).unwrap();
        let episodes = owner_command(&app, "repetition 100 7").unwrap();
        let episode = &episodes["episodes"][0];
        assert_eq!(episode["id"], trip);
        assert_eq!(episode["rule"], "consecutive");
        assert_eq!(episode["stop_state"], "done");
        assert_eq!(episode["stop"]["gateway_goal_cleared"], true);
        assert_eq!(episode["stop"]["claude_console"], "requested");
        assert!(
            status_line(&app.shared, key)
                .unwrap()
                .starts_with("Guardia de repetición: activa")
        );
        // Another topic is untouched.
        assert!(
            store
                .repetition_trips(Some(SessionKey::new(100, Some(8))), 5)
                .unwrap()
                .is_empty()
        );

        // The console reports its native interrupt and /goal clear.
        let report = super::super::stopping::command(
            &app,
            100,
            &format!("topics loop-stop 100 7 {trip} cleared"),
            None,
        )
        .await
        .unwrap();
        assert_eq!(report["recorded"], true);
        assert_eq!(
            store.repetition_trips(Some(key), 1).unwrap()[0]["native_stop"],
            "cleared"
        );

        // The human writes in the topic: the message is admitted and the next
        // reply, even the same line, is delivered again.
        {
            let conn = raw(&db);
            conn.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                 VALUES(9001,?1,'handled','',?2)",
                rusqlite::params![
                    json!({"update_id":9001,"message":{"message_id":5,"chat":{"id":100},
                        "message_thread_id":7,"from":{"id":100},"text":"¿Qué pasó?"}})
                    .to_string(),
                    Utc::now().to_rfc3339()
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO original_ingress_order(channel,event_id) VALUES('telegram','9001')",
                [],
            )
            .unwrap();
        }
        let after = super::super::stopping::command(&app, 100, &post(line), None)
            .await
            .unwrap();
        assert_eq!(after["queued"], true, "{after}");
        let resolved = &store.repetition_trips(Some(key), 1).unwrap()[0];
        assert_eq!(resolved["resolution"], "human_input");
        // A later loop is a new episode with its own single notice.
        for _ in 0..2 {
            super::super::stopping::command(&app, 100, &post(line), None)
                .await
                .unwrap();
        }
        run_pending(&app).await;
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM topic_publications WHERE kind='repetition_notice'"
            ),
            2
        );
    }

    #[test]
    fn the_notice_is_short_and_localized() {
        for rule in ["consecutive", "velocity"] {
            assert!(notice_text(true, rule).chars().count() < 140);
            assert!(notice_text(false, rule).starts_with("I stopped this topic's goal"));
        }
    }
}
