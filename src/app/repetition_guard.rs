//! Repetition guard: when a topic keeps sending the same reply, stop every
//! loop it has, hold back the further repeats, tell the paired human once in
//! that topic and raise one Alerts incident. Harness-agnostic and model-free.
//!
//! Detection runs wherever a reply leaves a topic (`observe`). The stop
//! actions run here, outside the reply path, from the shared recovery loop:
//! the Codex native thread goal is cleared and a Gateway goal is cleared,
//! each only while no human message reached the topic since the episode
//! opened (a running turn is never interrupted: it may be the human's).
//! A persistent Claude console that loops outside any Gateway turn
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

/// What the stop actions did, as the notice may state it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StopEffect {
    /// A goal was confirmed cleared.
    Stopped,
    /// The console was asked to stop; its own report follows separately.
    Asked,
    /// No goal was found or none could be confirmed cleared.
    Nothing,
}

pub(super) fn stop_effect(receipt: &Value) -> StopEffect {
    if receipt["codex_goal_cleared"] == true || receipt["gateway_goal_cleared"] == true {
        StopEffect::Stopped
    } else if receipt["claude_console"] == "requested" {
        StopEffect::Asked
    } else {
        StopEffect::Nothing
    }
}

/// The one short notice of an episode, in the human's language. It states
/// only what the stop receipt confirms.
pub(super) fn notice_text(spanish: bool, rule: &str, effect: StopEffect) -> String {
    let velocity = rule == "velocity";
    let why = match (spanish, velocity) {
        (true, false) => "estaba repitiendo la misma respuesta",
        (true, true) => "se relanzaba sin parar sin que le escribieras",
        (false, false) => "it kept repeating the same reply",
        (false, true) => "it kept relaunching itself with nobody writing",
    };
    match (spanish, effect) {
        (true, StopEffect::Stopped) => {
            format!("Frené el objetivo de este topic: {why}. Tus mensajes entran normalmente.")
        }
        (true, StopEffect::Asked) => format!(
            "Le pedí a la consola de este topic que frene su objetivo: {why}. Tus mensajes entran normalmente."
        ),
        (true, StopEffect::Nothing) => format!(
            "Este topic {why}; no encontré un objetivo activo que frenar. Tus mensajes entran normalmente."
        ),
        (false, StopEffect::Stopped) => {
            format!("I stopped this topic's goal: {why}. Your messages get through as usual.")
        }
        (false, StopEffect::Asked) => format!(
            "I asked this topic's console to stop its goal: {why}. Your messages get through as usual."
        ),
        (false, StopEffect::Nothing) => format!(
            "This topic looped ({why}); I found no active goal to stop. Your messages get through as usual."
        ),
    }
}

/// What a newer console forwarder says about one posted reply.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ConsoleMeta {
    pub at: Option<i64>,
    pub first: Option<String>,
    pub prompt: bool,
    /// A Gateway guard's own notice, not a model reply: never observed.
    pub notice: bool,
    /// The correction whose marked reply this is, and the console's native
    /// session: it goes the way of the turn's own `steer_reply`.
    pub steer: Option<uuid::Uuid>,
    pub session: Option<uuid::Uuid>,
}

impl ConsoleMeta {
    pub(super) fn parse(meta: &str) -> Result<Self> {
        let mut parsed = Self::default();
        for field in meta.split(',').filter(|f| !f.is_empty()) {
            match field.split_once('=') {
                Some(("at", value)) => parsed.at = Some(value.parse()?),
                Some(("first", value)) => {
                    anyhow::ensure!(uuid::Uuid::parse_str(value).is_ok(), "first must be a UUID");
                    parsed.first = Some(value.to_owned());
                }
                Some(("prompt", "1")) => parsed.prompt = true,
                Some(("notice", "1")) => parsed.notice = true,
                Some(("steer", value)) => parsed.steer = Some(value.parse()?),
                Some(("session", value)) => parsed.session = Some(value.parse()?),
                _ => bail!("Unknown console output field"),
            }
        }
        Ok(parsed)
    }
}

/// Observe one console reply posted outside Gateway turns. A later part of
/// a long reply is not a reply of its own: it follows its first part.
pub(super) fn observe_console(
    shared: &AppShared,
    key: SessionKey,
    human: i64,
    source: &str,
    text: &str,
    meta: &ConsoleMeta,
) -> crate::store::RepetitionObservation {
    if meta.notice {
        return Default::default();
    }
    if let Some(first) = meta.first.as_deref().filter(|first| *first != source) {
        let withheld = shared
            .store
            .repetition_withheld(key, &format!("console:{first}"))
            .ok()
            .flatten();
        return crate::store::RepetitionObservation {
            suppress: withheld.is_some(),
            opened: None,
            open: withheld,
        };
    }
    let event = crate::store::ReplyEvent {
        at: meta.at.unwrap_or_else(|| Utc::now().timestamp()),
        withhold: true,
        console_prompt: meta.prompt,
    };
    observe_event(
        shared,
        key,
        human,
        &format!("console:{source}"),
        text,
        event,
    )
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
    let event = crate::store::ReplyEvent {
        at: Utc::now().timestamp(),
        withhold: false,
        console_prompt: false,
    };
    observe_event(shared, key, human, source, text, event)
}

fn observe_event(
    shared: &AppShared,
    key: SessionKey,
    human: i64,
    source: &str,
    text: &str,
    event: crate::store::ReplyEvent,
) -> crate::store::RepetitionObservation {
    let Some(policy) = policy(shared) else {
        return Default::default();
    };
    match shared
        .store
        .repetition_observe(key, human, source, text, &policy, event)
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
        if receipt["skipped"] == "human_input" {
            if let Err(error) =
                app.shared
                    .store
                    .repetition_trip_skipped(&trip, &receipt, Utc::now().timestamp())
            {
                tracing::warn!(%error, "Repetition guard skip not retained");
            }
            continue;
        }
        let alerts = app.shared.config.alert_service();
        let notice = notice_text(spanish(&app.shared), &trip.rule, stop_effect(&receipt));
        match app.shared.store.repetition_trip_stopped(
            &trip,
            &receipt,
            &notice,
            alerts,
            Utc::now().timestamp(),
        ) {
            Ok(_) => {
                super::topic_publications::wake(app.shared.clone(), trip.key);
                app.shared.alerts_wakeup.notify_one();
            }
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
    // Right before each action: a human who wrote since the episode opened
    // owns the topic again, and nothing is stopped.
    let current = |receipt: &mut Value| {
        let current = app
            .shared
            .store
            .repetition_trip_current(trip)
            .unwrap_or(false);
        if !current {
            receipt["skipped"] = json!("human_input");
        }
        current
    };
    if !current(&mut receipt) {
        return receipt;
    }
    let session = app.shared.store.get_session(key).ok().flatten();
    // Codex: the native thread goal.
    if let Some(session) = session.as_ref()
        && let Some(thread) = session.codex_thread_id.as_deref()
    {
        if !current(&mut receipt) {
            return receipt;
        }
        let live = super::goals::control_live(app, session, crate::codex::GoalControl::Clear)
            .await
            .unwrap_or(false);
        let cleared = live || app.shared.codex.clear_goal(thread).await.unwrap_or(false);
        receipt["codex_goal_cleared"] = json!(cleared);
    }
    // Other harnesses: the Gateway goal loop, checked and cleared atomically.
    match app.shared.store.repetition_clear_gateway_goal(trip) {
        Ok(None) => {
            receipt["skipped"] = json!("human_input");
            return receipt;
        }
        Ok(Some(true)) => receipt["gateway_goal_cleared"] = json!(true),
        Ok(Some(false)) => {}
        Err(error) => tracing::warn!(%error, "Gateway goal of a looping topic unavailable"),
    }
    // A persistent Claude console: its forwarder interrupts and clears the
    // native goal when its next repeat reaches Gateway (see console-output).
    if trip.source == "console" {
        receipt["claude_console"] = json!("requested");
    }
    if stop_effect(&receipt) == StopEffect::Stopped {
        super::session_goal::record_guard(&app.shared, key);
    }
    receipt
}

/// The /status line of an open or recent episode of this topic.
pub(super) fn status_line(shared: &AppShared, key: SessionKey) -> Option<String> {
    let trips = shared.store.repetition_trips(Some(key), 1).ok()?;
    let trip = trips.first()?;
    let open = trip["resolved_at"].is_null();
    let spanish = spanish(shared);
    let at = crate::limits::people_time(chrono::DateTime::from_timestamp(
        trip["opened_at"].as_i64()?,
        0,
    )?)
    .format("%H:%M")
    .to_string();
    let suppressed = trip["suppressed"].as_i64().unwrap_or(0);
    let held = match (spanish, suppressed) {
        (_, 0) => String::new(),
        (true, n) => format!("; {n} respuesta(s) repetida(s) retenidas"),
        (false, n) => format!("; {n} repeated repl(ies) held back"),
    };
    Some(match (spanish, open) {
        (true, true) => format!("Guardia de repetición: activa desde {at}{held}."),
        (true, false) => format!("Guardia de repetición: último episodio {at}{held}."),
        (false, true) => format!("Repetition guard: active since {at}{held}."),
        (false, false) => format!("Repetition guard: last episode {at}{held}."),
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

    async fn console_app() -> (App, tempfile::NamedTempFile, SessionKey) {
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
        store
            .gateway_goal_set(key, 100, "Finish the roadmap", "parent")
            .unwrap();
        (app, db, key)
    }

    fn human_writes(db: &tempfile::NamedTempFile, update: i64) {
        let conn = raw(db);
        conn.execute(
            "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
             VALUES(?1,?2,'handled','',?3)",
            rusqlite::params![
                update,
                json!({"update_id":update,"message":{"message_id":5,"chat":{"id":100},
                    "message_thread_id":7,"from":{"id":100},"text":"¿Qué pasó?"}})
                .to_string(),
                Utc::now().to_rfc3339()
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO original_ingress_order(channel,event_id) VALUES('telegram',?1)",
            [update.to_string()],
        )
        .unwrap();
    }

    fn post_meta(text: &str, source: &str, meta: &str) -> String {
        format!(
            "topics console-output 100 7 {source} {} {meta}",
            base64::engine::general_purpose::STANDARD.encode(text)
        )
    }

    /// A correction's marked reply never becomes a message of its own: without
    /// that correction's record Gateway retains nothing.
    #[tokio::test]
    async fn a_correction_s_reply_is_not_ordinary_console_output() {
        let (app, _db, _key) = console_app().await;
        let offer = async |meta: String| {
            let source = uuid::Uuid::new_v4().to_string();
            let command = post_meta("Sí.", &source, &meta);
            super::super::stopping::command(&app, 100, &command, None).await
        };
        let steer = format!("steer={}", uuid::Uuid::new_v4());
        assert!(offer(steer.clone()).await.is_err());
        let reply = offer(format!("{steer},session={}", uuid::Uuid::new_v4()))
            .await
            .unwrap();
        assert_eq!(reply, json!({"queued":false,"receipt":"none"}));
        assert_eq!(offer(String::new()).await.unwrap()["receipt"], "new");
    }

    #[tokio::test]
    async fn human_input_between_the_trip_and_the_stop_skips_every_action() {
        let (app, db, key) = console_app().await;
        for _ in 0..3 {
            super::super::stopping::command(&app, 100, &post("Sigo esperando tu mensaje."), None)
                .await
                .unwrap();
        }
        assert_eq!(
            app.shared.store.repetition_trips_pending().unwrap().len(),
            1
        );
        // The human writes before the recovery loop runs the stop actions.
        human_writes(&db, 9100);
        run_pending(&app).await;
        assert!(
            app.shared.store.gateway_goal(key, 100).unwrap().is_some(),
            "The goal the human may have just set is kept"
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM topic_publications WHERE kind='repetition_notice'"
            ),
            0
        );
        let episode = &app.shared.store.repetition_trips(Some(key), 1).unwrap()[0];
        assert_eq!(episode["stop_state"], "skipped");
        assert_eq!(episode["resolution"], "human_input");
        assert!(
            app.shared
                .store
                .repetition_trips_pending()
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn long_replies_backlogs_and_console_prompts_are_not_loops_but_fast_relaunches_are() {
        let (app, db, key) = console_app().await;
        let base = Utc::now().timestamp() - 3600;
        let send = |text: String, source: String, meta: String| {
            let app = app.clone();
            async move {
                super::super::stopping::command(&app, 100, &post_meta(&text, &source, &meta), None)
                    .await
                    .unwrap()
            }
        };
        // One long reply in eight parts, posted together: one reply.
        let first = uuid::Uuid::new_v4().to_string();
        for part in 0..8 {
            let source = if part == 0 {
                first.clone()
            } else {
                uuid::Uuid::new_v4().to_string()
            };
            let reply = send(
                format!("Parte {part} de un informe largo con contenido distinto."),
                source,
                format!("at={base},first={first}"),
            )
            .await;
            assert_eq!(reply["queued"], true, "{reply}");
        }
        // A backlog flushed at once after an outage: produced a minute apart.
        for index in 0..8 {
            let reply = send(
                format!("Avance {index}: otra parte del trabajo real."),
                uuid::Uuid::new_v4().to_string(),
                format!("at={}", base + 60 + 60 * index),
            )
            .await;
            assert_eq!(reply["queued"], true);
        }
        // Someone working fast in the console itself.
        for index in 0..8 {
            send(
                format!("Respuesta rápida {index} a lo que escribí en la consola."),
                uuid::Uuid::new_v4().to_string(),
                format!("at={},prompt=1", base + 1000 + 2 * index),
            )
            .await;
        }
        assert!(
            app.shared
                .store
                .repetition_trips(Some(key), 5)
                .unwrap()
                .is_empty()
        );
        // Relaunching itself every two seconds, in varied words: a velocity
        // episode. Its replies are published (none is a repeat) and the
        // console is told to stop; it stays one episode while fast.
        let mut stops = Vec::new();
        for index in 0..20 {
            let reply = send(
                format!("Variante {index}: {} sigo acá", "x".repeat(index)),
                uuid::Uuid::new_v4().to_string(),
                format!("at={}", base + 2000 + 2 * index as i64),
            )
            .await;
            assert_eq!(reply["queued"], true, "{reply}");
            stops.push(reply["loop_stop"]["trip"].clone());
        }
        let trips = app.shared.store.repetition_trips(Some(key), 5).unwrap();
        assert_eq!(
            trips.len(),
            1,
            "One velocity episode, not one per seven replies"
        );
        assert_eq!(trips[0]["rule"], "velocity");
        assert_eq!(trips[0]["suppressed"], 0);
        assert!(stops[..6].iter().all(Value::is_null) && stops[19] == trips[0]["id"]);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM topic_repetition_replies WHERE suppressed_by IS NOT NULL"
            ),
            0
        );
        // A quiet gap ends it.
        send(
            "Terminé por ahora.".into(),
            uuid::Uuid::new_v4().to_string(),
            format!("at={}", base + 3000),
        )
        .await;
        assert_eq!(
            app.shared.store.repetition_trips(Some(key), 1).unwrap()[0]["resolution"],
            "quiet"
        );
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

    #[tokio::test]
    async fn a_prompt_typed_in_the_console_is_a_lasting_boundary() {
        let (app, _db, key) = console_app().await;
        let send = |meta: &'static str| {
            let app = app.clone();
            async move {
                super::super::stopping::command(
                    &app,
                    100,
                    &post_meta(
                        "Sigo con lo mismo de antes.",
                        &uuid::Uuid::new_v4().to_string(),
                        meta,
                    ),
                    None,
                )
                .await
                .unwrap()
            }
        };
        send("").await;
        send("").await;
        // Someone typed in the console: the replies before do not count again.
        send("prompt=1").await;
        send("").await;
        assert!(
            app.shared
                .store
                .repetition_trips(Some(key), 5)
                .unwrap()
                .is_empty()
        );
        send("").await;
        assert_eq!(
            app.shared
                .store
                .repetition_trips(Some(key), 5)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn the_notice_is_short_localized_and_states_only_the_confirmed_effect() {
        for rule in ["consecutive", "velocity"] {
            for effect in [StopEffect::Stopped, StopEffect::Asked, StopEffect::Nothing] {
                assert!(notice_text(true, rule, effect).chars().count() < 160);
            }
            assert!(
                notice_text(false, rule, StopEffect::Stopped)
                    .starts_with("I stopped this topic's goal")
            );
            assert!(notice_text(true, rule, StopEffect::Asked).starts_with("Le pedí a la consola"));
            assert!(
                notice_text(true, rule, StopEffect::Nothing)
                    .contains("no encontré un objetivo activo")
            );
        }
        assert_eq!(
            stop_effect(&json!({"codex_goal_cleared":false,"claude_console":"requested"})),
            StopEffect::Asked
        );
        assert_eq!(
            stop_effect(&json!({"codex_goal_cleared":false})),
            StopEffect::Nothing
        );
        assert_eq!(
            stop_effect(&json!({"gateway_goal_cleared":true})),
            StopEffect::Stopped
        );
        assert!(ConsoleMeta::parse("at=12,bogus=1").is_err());
        assert!(ConsoleMeta::parse("at=12,notice=1").unwrap().notice);
        assert_eq!(ConsoleMeta::parse("").unwrap(), ConsoleMeta::default());
    }
}
