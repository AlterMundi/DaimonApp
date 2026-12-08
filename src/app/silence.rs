//! Per-topic silence supervision and failure-storm circuit.
//!
//! One supervisor, independent of models, quota and topic writers, makes sure
//! every paired human original gets a visible status within seconds when it
//! is not incorporated, and stops automatic rounds of a topic after repeated
//! same-cause failures. It never cancels, replays or reorders an input and
//! never issues a Stop: human ingress and status stay available while open.
//! See docs/silence-supervision.md.
use super::*;
use crate::store::{CircuitIncident, CircuitOutcome, CircuitPolicy, human_channel};
use serde_json::Value;

fn settings(shared: &AppShared) -> Option<(i64, crate::interaction::SupervisionConfig)> {
    let cfg = shared.config.interaction.as_ref()?;
    cfg.supervision
        .enabled
        .then(|| (cfg.human_id, cfg.supervision.clone()))
}

fn spanish(shared: &AppShared) -> bool {
    matches!(
        shared.config.telegram.human_request_language,
        crate::config::HumanRequestLanguage::Es
    )
}

pub(super) fn policy(settings: &crate::interaction::SupervisionConfig) -> CircuitPolicy {
    CircuitPolicy {
        threshold: settings.failure_threshold.clamp(2, 20),
        window_seconds: settings.failure_window_seconds.clamp(10, 3600) as i64,
    }
}

fn producer(shared: &AppShared, root: &str, human: i64) -> String {
    match shared.store.interaction_source(root, human) {
        Ok(source) if human_channel(&source.channel) => "human".into(),
        Ok(source) => source.channel,
        Err(_) => "unknown".into(),
    }
}

/// The failure cause a routed portable outcome reports, or None when the
/// attempt completed or was deliberately interrupted (not a storm signal).
pub(super) fn portable_failure(outcome: &Value) -> Option<Option<String>> {
    if outcome.is_null() {
        return Some(Some("routed worker outcome unavailable".into()));
    }
    let phase = outcome["phase"].as_str().unwrap_or("unknown");
    match phase {
        "completed" => Some(None),
        "interrupted" | "cancelled" => None,
        _ => {
            let detail = ["reason", "code", "error", "terminal"]
                .iter()
                .find_map(|field| outcome[*field].as_str())
                .or_else(|| {
                    outcome["contextUnavailable"]
                        .as_bool()
                        .filter(|v| *v)
                        .map(|_| "context unavailable")
                })
                .unwrap_or("");
            Some(Some(format!("{phase} {detail}")))
        }
    }
}

/// Record one finished attempt. 'failure' None means the attempt completed.
pub(super) fn observe(
    shared: &Arc<AppShared>,
    key: SessionKey,
    root: &str,
    human: i64,
    attempt: &str,
    failure: Option<&str>,
) {
    let Some((_, settings)) = settings(shared) else {
        return;
    };
    if failure.is_some_and(|error| error.contains("cancelled")) {
        return;
    }
    let producer = producer(shared, root, human);
    match shared.store.circuit_record(
        key,
        &producer,
        attempt,
        failure,
        Utc::now().timestamp(),
        policy(&settings),
    ) {
        Ok(CircuitOutcome::Opened(incident)) => {
            tracing::error!(
                incident = incident.id,
                topic = key.thread_id,
                producer = incident.producer,
                cause = incident.cause,
                "Failure storm: topic circuit opened; automatic rounds withheld"
            );
        }
        Ok(CircuitOutcome::Closed(incident)) => {
            tracing::info!(
                incident = incident.id,
                topic = key.thread_id,
                failures = incident.failures,
                "Topic circuit closed by a completed turn"
            );
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "Circuit observation unavailable"),
    }
}

/// Whether automatic rounds into this topic are withheld.
pub(super) fn automatic_held(shared: &AppShared, key: SessionKey) -> bool {
    settings(shared).is_some() && matches!(shared.store.circuit_open(key), Ok(Some(_)))
}

/// Whether this input is an automatic round withheld by an open circuit.
/// Human ingress is never withheld: it is the circuit's one safe probe. A
/// quota continuation is admitted only after the provider verified renewed
/// allowance, so it is a single safe probe as well.
pub(super) fn automatic_input_held(
    shared: &AppShared,
    input: &crate::interaction::Instruction,
) -> bool {
    automatic_held(shared, input.target)
        && !shared
            .store
            .interaction_source(&input.id, input.human_id)
            .is_ok_and(|source| {
                human_channel(&source.channel) || source.channel == "local-quota-recovery"
            })
}

fn category(cause: &str, spanish: bool) -> &'static str {
    let has = |words: &[&str]| words.iter().any(|w| cause.contains(w));
    match (
        has(&["quota", "limit", "rate", "usage", "exhaust"]),
        has(&[
            "auth",
            "login",
            "permission",
            "credential",
            "denied",
            "expired",
        ]),
        has(&[
            "unavailable",
            "connect",
            "timeout",
            "closed",
            "missing",
            "not_submitted",
            "not submitted",
        ]),
        spanish,
    ) {
        (true, _, _, true) => "límite de uso del proveedor",
        (true, _, _, false) => "provider usage limit",
        (_, true, _, true) => "acceso o permisos",
        (_, true, _, false) => "access or permissions",
        (_, _, true, true) => "la sesión no está disponible",
        (_, _, true, false) => "the session is unavailable",
        (_, _, _, true) => "el mismo error del arnés",
        (_, _, _, false) => "the same harness error",
    }
}

/// What the session is executing, named for the human.
fn running_label(work: routing::RunningWork, spanish: bool) -> &'static str {
    use routing::RunningWork as W;
    match (work, spanish) {
        (W::HumanOriginal, true) => "tu mensaje anterior",
        (W::HumanOriginal, false) => "your previous message",
        (W::HelperResult, true) => "el resultado que le devolvió otra sesión",
        (W::HelperResult, false) => "a result another session returned to it",
        (W::Delegation, true) => "una consulta que le delegó otra sesión",
        (W::Delegation, false) => "a consultation another session delegated to it",
        (W::GoalRound, true) => "una ronda de su objetivo",
        (W::GoalRound, false) => "a round of its goal",
        (W::Other, true) => "otro trabajo",
        (W::Other, false) => "other work",
    }
}

/// "Guardé tu mensaje. La sesión sigue ejecutando X": the status of a human
/// original waiting while the topic's writer runs other work. A steer in
/// flight waits for the native receipt; otherwise the message goes at the
/// first boundary, before internal returns and goal rounds.
fn busy_text(label: &str, phase: &str, work: routing::RunningWork, es: bool) -> String {
    let what = running_label(work, es);
    let text = match (phase, es) {
        ("steering", true) => format!(
            "Guardé tu mensaje. La sesión sigue ejecutando {what}; se lo estoy pasando ahora y espero su confirmación."
        ),
        ("steering", false) => format!(
            "Your message is saved. The session is still running {what}; I am passing it in now and waiting for its receipt."
        ),
        (_, true) => format!(
            "Guardé tu mensaje. La sesión sigue ejecutando {what}; se lo paso en la primera pausa, antes que otros retornos."
        ),
        (_, false) => format!(
            "Your message is saved. The session is still running {what}; it gets your message at the first boundary, before other returns."
        ),
    };
    format!("#{label}: {text}")
}

/// "Tu mensaje ya entró en el turno en curso": the visible receipt of a
/// paired human's original that a running turn took at its next native
/// boundary while it was executing other work (a native goal round, a late
/// packet, a delegation), instead of keeping it queued until the turn ends.
fn steered_text(label: &str, work: routing::RunningWork, es: bool) -> String {
    let what = running_label(work, es);
    if es {
        format!(
            "#{label}: tu mensaje ya entró en el turno en curso. La sesión seguía ejecutando {what} y lo tomó en la siguiente pausa entre herramientas, sin esperar a que termine."
        )
    } else {
        format!(
            "#{label}: your message is in the running turn. The session was still running {what} and took it at the next tool boundary, without waiting for it to end."
        )
    }
}

/// The topic that took a steer, when the human wrote somewhere else.
fn topic_route(
    key: SessionKey,
    origin: &crate::interaction::ReturnRoute,
) -> Option<crate::interaction::ReturnRoute> {
    (origin.chat_id != key.chat_id || origin.thread_id != key.thread_id).then_some(
        crate::interaction::ReturnRoute {
            chat_id: key.chat_id,
            thread_id: key.thread_id,
            message_id: None,
        },
    )
}

/// The steers among `ids` still waiting for their native receipt. Taken
/// before a receipt is applied, so a replayed receipt shows nothing twice.
pub(super) fn steers_awaiting_receipt(shared: &AppShared, human: i64, ids: &[&str]) -> Vec<String> {
    ids.iter()
        .filter(|id| {
            shared
                .store
                .interaction_instruction(id, human)
                .ok()
                .flatten()
                .is_some_and(|i| i.phase == crate::interaction::TransportPhase::Steering)
        })
        .map(|id| (*id).to_owned())
        .collect()
}

/// Show the receipt for each paired human original among `ids` that a turn
/// rooted in other work (or running a native goal) just incorporated.
pub(super) fn steer_receipts(
    shared: &Arc<AppShared>,
    key: SessionKey,
    human: i64,
    native_goal: bool,
    ids: &[String],
) {
    let es = spanish(shared);
    for id in ids {
        let work = match routing::running_work(shared, key, id, None) {
            Some(routing::RunningWork::HumanOriginal) if native_goal => {
                routing::RunningWork::GoalRound
            }
            Some(routing::RunningWork::HumanOriginal) | None => continue,
            Some(work) => work,
        };
        let human_original = shared
            .store
            .interaction_source(id, human)
            .is_ok_and(|source| human_channel(&source.channel));
        if !human_original {
            continue;
        }
        let Ok(Some(instruction)) = shared.store.interaction_instruction(id, human) else {
            continue;
        };
        let text = steered_text(&routing::label(shared, key), work, es);
        // The receipt shows in the topic itself (Telegram topic and its web
        // view) as well as where the human wrote, when that was elsewhere
        // (the general conversation that routed the original here).
        if topic_route(key, &instruction.origin).is_some() {
            routing::notice_topic(shared.clone(), key, text.clone());
        }
        routing::notice_original(shared.clone(), instruction.origin, text);
    }
}

fn status_text(
    shared: &AppShared,
    key: SessionKey,
    phase: &str,
    circuit: Option<&CircuitIncident>,
    running: Option<routing::RunningWork>,
) -> (&'static str, String) {
    let label = routing::label(shared, key);
    let es = spanish(shared);
    if let Some(incident) = circuit {
        let why = category(&incident.cause, es);
        return (
            "circuit_open",
            if es {
                format!(
                    "#{label}: guardé tu mensaje. Esta sesión viene fallando por la misma causa ({why}) y paré sus reintentos automáticos; lo intento con tu mensaje y te aviso. No hace falta reenviarlo."
                )
            } else {
                format!(
                    "#{label}: your message is saved. This session keeps failing for the same cause ({why}) and its automatic retries are stopped; I am trying with your message and will report back. No need to resend it."
                )
            },
        );
    }
    if let Some(work) = running
        && matches!(phase, "queued" | "steering")
    {
        return ("waiting_busy", busy_text(&label, phase, work, es));
    }
    let (kind, es_text, en_text) = match phase {
        "queued" | "submitting" | "steering" => (
            "waiting_delivery",
            "guardé tu mensaje y lo estoy entregando a la sesión; todavía no confirmó que lo recibió.",
            "your message is saved and being delivered; the session has not confirmed it yet.",
        ),
        "retained_unsent" => (
            "retained",
            "guardé tu mensaje. La sesión todavía no pudo recibirlo; lo reintento solo, sin duplicarlo.",
            "your message is saved. The session could not take it yet; I retry by myself without duplicating it.",
        ),
        "uncertain" => (
            "uncertain",
            "guardé tu mensaje, pero no pude confirmar si la sesión lo recibió. No lo repito a ciegas; te aviso cuando sepa.",
            "your message is saved, but I could not confirm the session received it. I will not repeat it blindly; I will report back.",
        ),
        _ => (
            "rejected",
            "guardé tu mensaje, pero la sesión no lo aceptó. Queda guardado para reintentarlo.",
            "your message is saved, but the session did not accept it. It stays saved for a retry.",
        ),
    };
    (
        kind,
        format!("#{label}: {}", if es { es_text } else { en_text }),
    )
}

/// One bounded supervision pass. Returns how many statuses were shown.
pub(super) async fn pass(app: &App, human: i64, cutoff: &str) -> Result<usize> {
    let Some((_, settings)) = settings(&app.shared) else {
        return Ok(0);
    };
    let store = &app.shared.store;
    let now = Utc::now();
    let after = settings.status_after_seconds.clamp(1, 120) as i64;
    let mut shown = 0;
    for original in store.silent_originals(human, cutoff, &now.to_rfc3339(), 16)? {
        let circuit = store.circuit_open(original.target)?;
        let age = chrono::DateTime::parse_from_rfc3339(&original.captured_at)
            .map(|at| now.timestamp() - at.timestamp())
            .unwrap_or(i64::MAX);
        if circuit.is_none() && age < after {
            continue;
        }
        let own_turn = store
            .interaction_instruction(&original.id, human)?
            .and_then(|instruction| instruction.local_turn);
        let running = routing::running_work(&app.shared, original.target, &original.id, own_turn);
        let (kind, text) = status_text(
            &app.shared,
            original.target,
            &original.phase,
            circuit.as_ref(),
            running,
        );
        if !store.original_status_claim(&original.id, human, kind, now.timestamp())? {
            continue;
        }
        if age > 5 && circuit.is_none() {
            tracing::warn!(
                instruction = original.id,
                age,
                "Original status later than five seconds"
            );
        }
        let Some(instruction) = store.interaction_instruction(&original.id, human)? else {
            continue;
        };
        routing::notice_original(app.shared.clone(), instruction.origin, text);
        shown += 1;
    }
    if let Some(path) = settings.projection.as_deref() {
        let silent_before = (now - chrono::Duration::seconds(after)).to_rfc3339();
        let value = store.supervision_projection(human, cutoff, &silent_before, now.timestamp())?;
        write_projection(path, &value)?;
    }
    Ok(shown)
}

fn write_projection(path: &std::path::Path, value: &Value) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let pending = path.with_extension("json.pending");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&pending)?;
    file.write_all(serde_json::to_string(value)?.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    std::fs::rename(&pending, path)?;
    Ok(())
}

pub(super) async fn run(app: App) {
    let Some((human, settings)) = settings(&app.shared) else {
        return;
    };
    let cutoff = match app.shared.store.supervision_cutoff() {
        Ok(cutoff) => cutoff,
        Err(error) => {
            tracing::warn!(%error, "Silence supervision unavailable");
            return;
        }
    };
    let mut interval =
        tokio::time::interval(Duration::from_secs(settings.interval_seconds.clamp(1, 30)));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = app.shared.shutdown.cancelled() => return,
            _ = interval.tick() => {},
        }
        if let Err(error) = pass(&app, human, &cutoff).await {
            tracing::warn!(%error, "Silence supervision pass incomplete; it retries");
        }
    }
}

/// Owner control: 'input circuit list|close TOPIC'.
pub(super) fn command(app: &App, args: &str) -> Result<Value> {
    let mut words = args.split_whitespace();
    match (words.next(), words.next(), words.next()) {
        (Some("list"), None, None) => Ok(serde_json::json!({
            "kind": "topic_circuits",
            "circuits": app.shared.store.circuits(true)?,
        })),
        (Some("close"), Some(topic), None) => {
            let cfg = routing::profile(&app.shared)?;
            let thread = topic.trim_start_matches('t').parse::<i64>()?;
            let key = SessionKey::new(cfg.chat_id, Some(thread));
            let closed =
                app.shared
                    .store
                    .circuit_close(key, "owner_closed", Utc::now().timestamp())?;
            Ok(serde_json::json!({"kind": "topic_circuit_closed", "incident": closed}))
        }
        _ => bail!("Use input circuit list|close TOPIC"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use routing::RunningWork as W;

    #[test]
    fn a_steer_receipt_also_shows_in_the_topic_that_took_it() {
        let topic = SessionKey {
            chat_id: 5,
            thread_id: 46,
        };
        let general = crate::interaction::ReturnRoute {
            chat_id: 5,
            thread_id: 1,
            message_id: None,
        };
        let shown = topic_route(topic, &general).expect("topic receipt");
        assert_eq!(
            (shown.chat_id, shown.thread_id, shown.message_id),
            (5, 46, None)
        );
        // Written in the topic itself: one receipt there, not two.
        let own = crate::interaction::ReturnRoute {
            chat_id: 5,
            thread_id: 46,
            message_id: Some(9),
        };
        assert!(topic_route(topic, &own).is_none());
    }

    #[test]
    fn a_message_taken_into_a_running_native_goal_gets_a_visible_receipt() {
        assert_eq!(
            steered_text("Game Mode", W::GoalRound, true),
            "#Game Mode: tu mensaje ya entró en el turno en curso. La sesión seguía ejecutando una ronda de su objetivo y lo tomó en la siguiente pausa entre herramientas, sin esperar a que termine."
        );
        assert!(
            steered_text("Game Mode", W::Other, false)
                .starts_with("#Game Mode: your message is in the running turn.")
        );
    }

    #[test]
    fn a_waiting_original_names_what_the_session_is_running() {
        assert_eq!(
            busy_text("General", "queued", W::HumanOriginal, true),
            "#General: Guardé tu mensaje. La sesión sigue ejecutando tu mensaje anterior; se lo paso en la primera pausa, antes que otros retornos."
        );
        assert!(
            busy_text("General", "queued", W::HelperResult, true)
                .contains("sigue ejecutando el resultado que le devolvió otra sesión")
        );
        assert!(
            busy_text("General", "queued", W::GoalRound, true)
                .contains("sigue ejecutando una ronda de su objetivo")
        );
        assert!(
            busy_text("General", "steering", W::Delegation, true)
                .contains("espero su confirmación")
        );
        assert!(busy_text("General", "queued", W::Other, false).starts_with(
            "#General: Your message is saved. The session is still running other work"
        ));
    }
}
