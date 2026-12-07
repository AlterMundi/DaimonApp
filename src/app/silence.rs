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
            announce_open(shared.clone(), incident);
        }
        Ok(CircuitOutcome::Closed(incident)) => {
            tracing::info!(
                incident = incident.id,
                topic = key.thread_id,
                failures = incident.failures,
                "Topic circuit closed by a completed turn"
            );
            announce_closed(shared.clone(), incident);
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

fn open_text(shared: &AppShared, incident: &CircuitIncident) -> String {
    let label = routing::label(
        shared,
        SessionKey::new(incident.chat_id, Some(incident.thread_id)),
    );
    let es = spanish(shared);
    let why = category(&incident.cause, es);
    if es {
        format!(
            "#{label}: paré los reintentos automáticos de esta sesión. Falló {} veces seguidas en menos de un minuto por la misma causa ({why}). Nada se perdió: tus mensajes siguen entrando y quedan guardados. Cuando me escribas lo intento una vez; si ese turno termina bien, retomo solo lo pendiente.",
            incident.failures
        )
    } else {
        format!(
            "#{label}: I stopped this session's automatic retries. It failed {} times in a row within a minute for the same cause ({why}). Nothing is lost: your messages still arrive and stay saved. When you write I try once; if that turn completes, I resume what is pending.",
            incident.failures
        )
    }
}

fn topic_message(shared: Arc<AppShared>, key: SessionKey, text: String) {
    tokio::spawn(async move {
        let msg = SendMessage::html(
            key.chat_id,
            Some(key.thread_id).filter(|id| *id != 0),
            render_markdown_to_html(&text),
        );
        if shared
            .telegram
            .send_message_checked(key.chat_id, || Ok(Some((msg, ()))))
            .await
            .is_err()
        {
            tracing::warn!(
                topic = key.thread_id,
                "Supervision notice could not be confirmed"
            );
        }
    });
}

fn announce_open(shared: Arc<AppShared>, incident: CircuitIncident) {
    if !shared
        .store
        .circuit_claim_announcement(&incident.id, Utc::now().timestamp())
        .unwrap_or(false)
    {
        return;
    }
    let text = open_text(&shared, &incident);
    topic_message(
        shared,
        SessionKey::new(incident.chat_id, Some(incident.thread_id)),
        text,
    );
}

fn announce_closed(shared: Arc<AppShared>, incident: CircuitIncident) {
    if incident.announced_at.is_none() {
        return;
    }
    let key = SessionKey::new(incident.chat_id, Some(incident.thread_id));
    let label = routing::label(&shared, key);
    let text = if spanish(&shared) {
        format!("#{label}: la sesión volvió a responder; reanudé los reintentos automáticos.")
    } else {
        format!("#{label}: the session answers again; automatic retries resumed.")
    };
    topic_message(shared, key, text);
}

fn status_text(
    shared: &AppShared,
    key: SessionKey,
    phase: &str,
    circuit: Option<&CircuitIncident>,
    busy: bool,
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
    let (kind, es_text, en_text) = match phase {
        "queued" | "steering" if busy => (
            "waiting_busy",
            "guardé tu mensaje. La sesión está terminando otro trabajo; se lo paso apenas se libere.",
            "your message is saved. The session is finishing other work; it gets your message as soon as it is free.",
        ),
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
    // An incident opened before a restart is still announced exactly once.
    for incident in store.circuits(false)? {
        if incident.announced_at.is_none() {
            announce_open(app.shared.clone(), incident);
        }
    }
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
        let busy = routing::busy_with_other(&app.shared, original.target, &original.id);
        let (kind, text) = status_text(
            &app.shared,
            original.target,
            &original.phase,
            circuit.as_ref(),
            busy,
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
        routing::notice(app.shared.clone(), instruction.origin, text);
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
            if let Some(incident) = closed.clone() {
                announce_closed(app.shared.clone(), incident);
            }
            Ok(serde_json::json!({"kind": "topic_circuit_closed", "incident": closed}))
        }
        _ => bail!("Use input circuit list|close TOPIC"),
    }
}
