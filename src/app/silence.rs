//! Per-topic silence supervision and failure-storm circuit.
//!
//! One supervisor, independent of models, quota and topic writers, makes sure
//! every paired human original gets a visible status within seconds when it
//! is not incorporated, and stops automatic rounds of a topic after repeated
//! same-cause failures. It never cancels, replays or reorders an input and
//! never issues a Stop: human ingress and status stay available while open.
//! See docs/silence-supervision.md.
use super::*;
use crate::store::{
    CircuitIncident, CircuitOutcome, CircuitPolicy, cause_words, circuit_probe_after, human_channel,
};

/// A circuit whose last failure is older than this no longer speaks for the
/// session: a new original gets the ordinary status, never "keeps failing".
const CIRCUIT_RECENT_SECONDS: i64 = 600;
use serde_json::{Value, json};

fn settings(shared: &AppShared) -> Option<(i64, crate::interaction::SupervisionConfig)> {
    let cfg = shared.config.interaction.as_ref()?;
    cfg.supervision
        .enabled
        .then(|| (cfg.human_id, cfg.supervision.clone()))
}

pub(super) fn spanish(shared: &AppShared) -> bool {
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
/// After `circuit_probe_after` (120 s, doubling per failed probe up to an hour)
/// without a new failure the circuit is half open: one automatic round may go
/// through as a probe. A failed probe counts
/// on the same incident and closes the gate again; a completed one closes the
/// circuit. Retained originals therefore never wait for the next human
/// message once the cause has cleared.
pub(super) fn automatic_held(shared: &AppShared, key: SessionKey) -> bool {
    if settings(shared).is_none() {
        return false;
    }
    match shared.store.circuit_open(key) {
        Ok(Some(incident)) => !probe_due(&incident, Utc::now().timestamp()),
        _ => false,
    }
}

fn probe_due(incident: &CircuitIncident, now: i64) -> bool {
    now - incident.last_failure_at >= circuit_probe_after(incident.failures)
}

/// The circuit only speaks for the session while its failures are recent.
fn recent_circuit(incident: Option<CircuitIncident>, now: i64) -> Option<CircuitIncident> {
    incident.filter(|c| now - c.last_failure_at <= CIRCUIT_RECENT_SECONDS)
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

/// The status of a human original waiting while the topic's writer runs
/// other work. A steer in flight waits for the native receipt; otherwise the
/// message goes at the first boundary, before internal returns and goal rounds.
fn busy_text(label: &str, phase: &str, work: routing::RunningWork, es: bool) -> String {
    let what = running_label(work, es);
    let text = match (phase, es) {
        ("steering", true) => format!("recibido; la sesión está con {what} y se lo paso ahora."),
        ("steering", false) => {
            format!("received; the session is on {what} and I am passing it in now.")
        }
        (_, true) => format!("recibido; la sesión está con {what} y después sigue con el tuyo."),
        (_, false) => format!("received; the session is on {what} and takes yours next."),
    };
    format!("#{label}: {text}")
}

/// The receipt of a paired human's original that a running turn took at its
/// next native boundary while it was executing other work. It replaces the
/// message's status line when there is one.
fn steered_text(label: &str, work: routing::RunningWork, es: bool) -> String {
    let what = running_label(work, es);
    if es {
        format!("#{label}: tu mensaje ya entró en el turno en curso ({what}).")
    } else {
        format!("#{label}: your message is in the running turn ({what}).")
    }
}

/// Where a steer receipt shows. In the topic the human wrote in, the
/// message's reactions already show it entered the running turn, so a text
/// receipt there is only noise (#1481 for queued statuses). A message the
/// general relayed to another topic gets the receipt where the human wrote it
/// and in the topic that took it.
fn receipt_routes(
    key: SessionKey,
    origin: &crate::interaction::ReturnRoute,
) -> Vec<crate::interaction::ReturnRoute> {
    match topic_route(key, origin) {
        Some(topic) => vec![topic, origin.clone()],
        None => vec![],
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
        let routes = receipt_routes(key, &instruction.origin);
        if routes.is_empty() {
            continue;
        }
        let text = steered_text(&routing::label(shared, key), work, es);
        // The receipt shows in the topic itself (Telegram topic and its web
        // view) as well as where the human wrote (the general conversation
        // that routed the original here).
        routing::notice_topic(shared.clone(), key, text.clone());
        routing::notice_original(shared.clone(), instruction.origin, text);
    }
}

/// One short line per original. "Failing" is said only for a circuit with
/// recent repeated failures, and a cause only when it is known.
fn status_text(
    label: &str,
    es: bool,
    phase: &str,
    circuit: Option<&CircuitIncident>,
    running: Option<routing::RunningWork>,
) -> (&'static str, String) {
    if let Some(incident) = circuit {
        let text = match (cause_words(&incident.cause, es), es) {
            (Some(why), true) => format!(
                "recibido. Los últimos intentos en esta sesión fallaron ({why}); lo intento con tu mensaje y te aviso acá."
            ),
            (None, true) => "recibido. Los últimos intentos en esta sesión fallaron; lo intento con tu mensaje y te aviso acá.".to_owned(),
            (Some(why), false) => format!(
                "received. The last attempts in this session failed ({why}); I am trying with your message and will update here."
            ),
            (None, false) => "received. The last attempts in this session failed; I am trying with your message and will update here.".to_owned(),
        };
        return ("circuit_open", format!("#{label}: {text}"));
    }
    if let Some(work) = running
        && matches!(phase, "queued" | "steering")
    {
        return ("waiting_busy", busy_text(label, phase, work, es));
    }
    let (kind, es_text, en_text) = match phase {
        "queued" | "submitting" | "steering" => (
            "waiting_delivery",
            "recibido; se lo estoy entregando a la sesión.",
            "received; delivering it to the session.",
        ),
        "retained_unsent" => (
            "retained",
            "recibido; la sesión todavía no lo tomó. Lo reintento automáticamente, sin duplicarlo.",
            "received; the session has not taken it yet. I retry by myself without duplicating it.",
        ),
        "uncertain" => (
            "uncertain",
            "recibido, pero no sé si la sesión lo tomó. No lo repito a ciegas; te aviso acá.",
            "received, but I do not know whether the session took it. I will not repeat it blindly; I will update here.",
        ),
        _ => (
            "rejected",
            "recibido, pero la sesión no lo aceptó. Queda guardado; si no ves respuesta, mandalo de nuevo.",
            "received, but the session did not accept it. It is saved; if you see no answer, send it again.",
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
    let notice_since = store.silence_notice_since(cutoff)?;
    // In the topic the human wrote in, reactions show a message on its way;
    // only a relay from another conversation gets a text status there.
    for original in store.silent_originals(human, &notice_since, &now.to_rfc3339(), 16, true)? {
        let age = chrono::DateTime::parse_from_rfc3339(&original.captured_at)
            .map(|at| now.timestamp() - at.timestamp())
            .unwrap_or(i64::MAX);
        // Nothing to say while the reply may still arrive in time, even when
        // the topic's circuit is open: the original is the circuit's probe.
        if age < after {
            continue;
        }
        let circuit = recent_circuit(store.circuit_open(original.target)?, now.timestamp());
        let own_turn = store
            .interaction_instruction(&original.id, human)?
            .and_then(|instruction| instruction.local_turn);
        let running = routing::running_work(&app.shared, original.target, &original.id, own_turn);
        let (kind, text) = status_text(
            &routing::label(&app.shared, original.target),
            spanish(&app.shared),
            &original.phase,
            circuit.as_ref(),
            running,
        );
        if !store.original_status_claim(&original.id, human, kind, now.timestamp())? {
            continue;
        }
        if age > after + 5 {
            tracing::warn!(instruction = original.id, age, "Original status late");
        }
        let Some(instruction) = store.interaction_instruction(&original.id, human)? else {
            continue;
        };
        routing::notice_original(app.shared.clone(), instruction.origin, text);
        shown += 1;
    }
    if let Err(error) = human_waiting_pass(app, human, cutoff, &settings, now) {
        tracing::warn!(%error, "Human-waiting markers not updated; the next pass retries");
    }
    if let Some(path) = settings.projection.as_deref() {
        let silent_before = (now - chrono::Duration::seconds(after)).to_rfc3339();
        let value = store.supervision_projection(human, cutoff, &silent_before, now.timestamp())?;
        write_projection(path, &value)?;
    }
    Ok(shown)
}

/// Human originals older than this no longer hold a console: a message stuck
/// that long is a delivery failure the supervisor and Alerts report, not a
/// reason to refuse a session's tools.
const HUMAN_WAITING_WINDOW_SECONDS: i64 = 2 * 3600;

fn human_waiting_dir(
    settings: &crate::interaction::SupervisionConfig,
) -> Option<std::path::PathBuf> {
    if !settings.human_waiting {
        return None;
    }
    settings.human_waiting_dir.clone().or_else(|| {
        std::env::var_os("HOME")
            .map(|home| std::path::PathBuf::from(home).join(".local/state/dm-human-waiting"))
    })
}

/// One console's waiting human originals: those queued behind other work and
/// those already pasted into its running turn (steering), each with its count
/// and oldest capture (UNIX seconds).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Waiting {
    pub queued: usize,
    pub queued_oldest: Option<i64>,
    pub steering: usize,
    pub steering_oldest: Option<i64>,
}

/// Per-console human-waiting markers, keyed by the Gateway session that names
/// the console. The topic's own current root is not waiting. Read by the
/// console hooks (docs/human-waiting.md).
pub(super) fn waiting_markers(
    waiting: &[crate::store::WaitingOriginal],
    own_root: impl Fn(SessionKey) -> Option<String>,
) -> std::collections::BTreeMap<i64, Waiting> {
    let mut topics = std::collections::BTreeMap::<i64, Waiting>::new();
    let mut roots = std::collections::HashMap::<SessionKey, Option<String>>::new();
    for original in waiting {
        let root = roots
            .entry(original.target)
            .or_insert_with(|| own_root(original.target));
        if root.as_deref() == Some(original.id.as_str()) {
            continue;
        }
        let entry = topics.entry(original.session).or_default();
        let (count, oldest) = if original.steering {
            (&mut entry.steering, &mut entry.steering_oldest)
        } else {
            (&mut entry.queued, &mut entry.queued_oldest)
        };
        *count += 1;
        *oldest = Some(oldest.map_or(original.captured_at, |at| at.min(original.captured_at)));
    }
    topics
}

static WRITTEN_MARKERS: std::sync::Mutex<Option<std::collections::BTreeSet<i64>>> =
    std::sync::Mutex::new(None);

fn sync_waiting_markers(
    dir: &std::path::Path,
    topics: &std::collections::BTreeMap<i64, Waiting>,
    human: Option<&str>,
    now: i64,
    valid_for: i64,
) -> Result<()> {
    let mut written = WRITTEN_MARKERS.lock().expect("marker mutex poisoned");
    sync_markers_in(&mut written, dir, topics, human, now, valid_for)
}

/// Write or refresh each waiting console's marker and remove the markers of
/// consoles nobody waits on any more. `written` is None before the first pass.
/// A marker is valid until `now + valid_for`: a Gateway that stops writing
/// never keeps a console refused.
pub(super) fn sync_markers_in(
    written: &mut Option<std::collections::BTreeSet<i64>>,
    dir: &std::path::Path,
    topics: &std::collections::BTreeMap<i64, Waiting>,
    human: Option<&str>,
    now: i64,
    valid_for: i64,
) -> Result<()> {
    let previous = match written.take() {
        Some(previous) => previous,
        // First pass after a start: markers of an earlier Gateway are stale.
        None => std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .filter_map(|entry| entry.ok())
                    .filter_map(|entry| {
                        entry
                            .file_name()
                            .to_str()?
                            .strip_suffix(".json")?
                            .parse::<i64>()
                            .ok()
                    })
                    .collect()
            })
            .unwrap_or_default(),
    };
    if topics.is_empty() && previous.is_empty() {
        *written = Some(previous);
        return Ok(());
    }
    if !topics.is_empty() {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    for (session, waiting) in topics {
        let oldest = [waiting.queued_oldest, waiting.steering_oldest]
            .into_iter()
            .flatten()
            .min();
        let value = serde_json::json!({
            "schema": "telecodex.human-waiting/v1",
            "topic": session.to_string(),
            "count": waiting.queued + waiting.steering,
            "oldestCapturedAt": oldest,
            "queued": waiting.queued,
            "queuedOldestCapturedAt": waiting.queued_oldest,
            "steering": waiting.steering,
            "steeringOldestCapturedAt": waiting.steering_oldest,
            "observedAt": now,
            "validUntil": now + valid_for,
            "human": human,
        });
        write_projection(&dir.join(format!("{session}.json")), &value)?;
    }
    for session in previous.difference(&topics.keys().copied().collect()) {
        match std::fs::remove_file(dir.join(format!("{session}.json"))) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    *written = Some(topics.keys().copied().collect());
    Ok(())
}

fn human_waiting_pass(
    app: &App,
    human: i64,
    cutoff: &str,
    settings: &crate::interaction::SupervisionConfig,
    now: chrono::DateTime<Utc>,
) -> Result<()> {
    let Some(dir) = human_waiting_dir(settings) else {
        return Ok(());
    };
    let not_before = (now - chrono::Duration::seconds(HUMAN_WAITING_WINDOW_SECONDS)).to_rfc3339();
    let waiting = app
        .shared
        .store
        .human_waiting(human, cutoff, &not_before, 256)?;
    let topics = waiting_markers(&waiting, |key| routing::run_root(&app.shared, key));
    let name = app
        .shared
        .config
        .interaction
        .as_ref()
        .and_then(|cfg| cfg.original_delivery.human_name.clone());
    let valid_for = 3 * settings.interval_seconds.clamp(1, 30) as i64 + 2;
    sync_waiting_markers(&dir, &topics, name.as_deref(), now.timestamp(), valid_for)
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
    #[cfg(target_os = "linux")]
    if settings.console_health_reopen {
        tokio::spawn(run_console_checks(app.clone(), human));
    }
    #[cfg(target_os = "linux")]
    if let Some(budget) = settings.console_budget.clone() {
        tokio::spawn(run_console_budget(app.clone(), human, budget));
    }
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

#[cfg(target_os = "linux")]
async fn run_console_checks(app: App, human: i64) {
    let Ok(cfg) = routing::profile(&app.shared) else {
        return;
    };
    let mut interval = tokio::time::interval(Duration::from_secs(60));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut checked = std::collections::HashMap::<String, (i64, String)>::new();
    loop {
        tokio::select! {
            _ = app.shared.shutdown.cancelled() => return,
            _ = interval.tick() => {}
        }
        let Ok(incidents) = app.shared.store.circuits(false) else {
            continue;
        };
        let now = Utc::now().timestamp();
        checked.retain(|id, _| incidents.iter().any(|incident| &incident.id == id));
        let Some(incident) = incidents.iter().rev().find(|incident| {
            incident.chat_id == cfg.chat_id
                && incident.thread_id > 0
                && matches!(
                    routing::portable_topic(
                        &app.shared,
                        SessionKey::new(incident.chat_id, Some(incident.thread_id)),
                    ),
                    Some((crate::interaction::ForegroundEngine::Claude, _))
                )
                && checked
                    .get(&incident.id)
                    .is_none_or(|(last, _)| now - last >= 300)
        }) else {
            continue;
        };
        let reason = match check_console(&app, human, incident).await {
            Ok(receipt) => receipt["reason"]
                .as_str()
                .unwrap_or("health_unknown")
                .to_owned(),
            Err(_) => "console_health_inspection_failed".to_owned(),
        };
        let changed = checked
            .get(&incident.id)
            .is_none_or(|(_, previous)| previous != &reason);
        if changed {
            tracing::info!(topic=incident.thread_id, %reason, "Model-free console health check");
            if let Some((class, text)) = console_health_notice(&reason, spanish(&app.shared)) {
                match app
                    .shared
                    .store
                    .claim_console_health_notice(incident, class)
                {
                    Ok(true) => routing::notice_topic(
                        app.shared.clone(),
                        SessionKey::new(incident.chat_id, Some(incident.thread_id)),
                        text,
                    ),
                    Ok(false) => {}
                    Err(error) => tracing::warn!(%error, "Console health status unavailable"),
                }
            }
        }
        checked.insert(incident.id.clone(), (now, reason));
    }
}

#[cfg(target_os = "linux")]
fn console_health_notice(reason: &str, es: bool) -> Option<(&'static str, String)> {
    let (class, spanish, english) = match reason {
        "session_boundary_unsettled" => (
            "unsettled",
            "todavía no puedo confirmar el estado del último turno",
            "I still cannot verify the last turn's state",
        ),
        "console_composer_not_ready" => (
            "composer",
            "la entrada de la consola no está vacía o espera una confirmación",
            "the console input is not empty or is waiting for confirmation",
        ),
        "console_writer_busy"
        | "console_turn_unsettled"
        | "console_has_client"
        | "console_work_active"
        | "console_agents_active" => (
            "busy",
            "la consola tiene trabajo en curso o alguien conectado",
            "the console has work in progress or someone connected",
        ),
        "console_not_live" | "console_binding_changed" | "native_transcript_unavailable" => (
            "native",
            "no pude comprobar que la consola esté conectada a este historial",
            "I could not verify that the console is connected to this history",
        ),
        "console_agents_unreadable" | "console_health_inspection_failed" | "health_unknown" => (
            "inspection",
            "no pude comprobar el estado de la consola",
            "I could not check the console's state",
        ),
        _ => return None,
    };
    let text = if es {
        format!("La recuperación automática sigue en pausa: {spanish}.")
    } else {
        format!("Automatic recovery is still on hold: {english}.")
    };
    Some((class, text))
}

#[cfg(target_os = "linux")]
async fn check_console(app: &App, human: i64, incident: &CircuitIncident) -> Result<Value> {
    let key = SessionKey::new(incident.chat_id, Some(incident.thread_id));
    let store = &app.shared.store;
    let Some(target) = store.circuit_console_target(key, human)? else {
        return Ok(json!({"closed":false,"reason":"session_boundary_unsettled"}));
    };
    let Some((crate::interaction::ForegroundEngine::Claude, profile)) =
        routing::portable_topic(&app.shared, key)
    else {
        return Ok(json!({"closed":false,"reason":"not_a_claude_console"}));
    };
    let proof = console_lifecycle(
        profile,
        target.session,
        &target.native,
        &target.workspace,
        "health",
    )
    .await?;
    if proof["state"] != "ready" {
        return Ok(
            json!({"closed":false,"reason":proof["reason"].as_str().unwrap_or("console_not_live")}),
        );
    }
    let closed =
        store.circuit_close_on_console_health(incident, human, &target, Utc::now().timestamp())?;
    Ok(
        json!({"closed":closed,"reason":if closed { "console_health_verified" } else { "health_proof_stale" }}),
    )
}

#[cfg(target_os = "linux")]
async fn console_lifecycle(
    profile: &crate::interaction::ForegroundConfig,
    session: i64,
    native: &str,
    workspace: &str,
    action: &str,
) -> Result<Value> {
    let proof = console_control(
        profile,
        "--console-lifecycle",
        Some(json!({
            "topicId":session.to_string(),"sessionId":native,"workspace":workspace,"action":action
        })),
    )
    .await?;
    anyhow::ensure!(
        proof["sessionId"] == native && proof["action"] == action,
        "Console lifecycle coordinates changed"
    );
    Ok(proof)
}

#[cfg(target_os = "linux")]
pub(super) async fn console_control(
    profile: &crate::interaction::ForegroundConfig,
    operation: &str,
    input: Option<Value>,
) -> Result<Value> {
    use std::process::Stdio;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let command = &profile.worker_command;
    let profile_position = command
        .iter()
        .position(|arg| arg == "--profile")
        .filter(|position| *position > 0 && position + 1 < command.len())
        .context("No configured console worker")?;
    let mut process = tokio::process::Command::new(&command[0]);
    process.args(&command[1..profile_position]).arg(operation);
    if input.is_some() {
        process.arg(&command[profile_position + 1]);
    }
    let mut child = process
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdin = child
        .stdin
        .take()
        .context("Console control input unavailable")?;
    let mut stdout = child
        .stdout
        .take()
        .context("Console control output unavailable")?
        .take(8193);
    tokio::time::timeout(Duration::from_secs(30), async {
        if let Some(input) = input {
            let mut request = serde_json::to_vec(&input)?;
            request.push(b'\n');
            stdin.write_all(&request).await?;
        }
        drop(stdin);
        let mut response = Vec::new();
        stdout.read_to_end(&mut response).await?;
        anyhow::ensure!(
            response.len() <= 8192 && child.wait().await?.success(),
            "Console lifecycle inspection failed"
        );
        Ok::<Value, anyhow::Error>(serde_json::from_slice(&response)?)
    })
    .await?
}

#[cfg(target_os = "linux")]
fn available_memory_mib() -> Result<u64> {
    let stats = std::fs::read_to_string("/proc/meminfo")?;
    let kib = stats
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))
        .and_then(|line| line.split_whitespace().next())
        .context("Available host memory unavailable")?
        .parse::<u64>()?;
    Ok(kib / 1024)
}

#[cfg(target_os = "linux")]
async fn live_console_inventory(
    profile: &crate::interaction::ForegroundConfig,
) -> Result<Vec<i64>> {
    let inventory = console_control(profile, "--console-inventory", None).await?;
    anyhow::ensure!(
        inventory["state"] == "observed",
        "Console inventory not observed"
    );
    let sessions = inventory["sessions"]
        .as_array()
        .context("Console inventory missing")?;
    anyhow::ensure!(sessions.len() <= 256, "Console inventory too large");
    sessions
        .iter()
        .map(|id| {
            id.as_str()
                .context("Invalid console inventory item")?
                .parse::<i64>()
                .context("Invalid console ID")
        })
        .collect()
}

pub(super) async fn release_archived_console(
    _app: &App,
    _human: i64,
    _key: SessionKey,
    _session: i64,
    _inventory: &mut Option<Option<Vec<i64>>>,
) -> Value {
    #[cfg(target_os = "linux")]
    {
        let (app, human, key, session, inventory) = (_app, _human, _key, _session, _inventory);
        let Some(profile) = routing::profile(&app.shared)
            .ok()
            .and_then(|cfg| cfg.claude_foreground)
        else {
            return json!({"state":"not_observed","reason":"managed_claude_profile_unavailable"});
        };
        if inventory.is_none() {
            *inventory = Some(live_console_inventory(&profile).await.ok());
        }
        let Some(Some(live)) = inventory else {
            return json!({"state":"not_observed","reason":"managed_console_inventory_unavailable"});
        };
        if !live.contains(&session) {
            return json!({"state":"no_active_managed_unit"});
        }
        let store = &app.shared.store;
        let Ok(Some(target)) = store.circuit_console_target(key, human) else {
            return json!({"state":"refused","reason":"session_boundary_unsettled"});
        };
        if target.session != session {
            return json!({"state":"refused","reason":"session_binding_changed"});
        }
        let Some((crate::interaction::ForegroundEngine::Claude, selected)) =
            routing::portable_topic(&app.shared, key)
        else {
            return json!({"state":"refused","reason":"claude_route_not_current"});
        };
        match console_lifecycle(selected, session, &target.native, &target.workspace, "park").await
        {
            Ok(proof) => json!({"state":proof["state"],"reason":proof["reason"]}),
            Err(_) => json!({"state":"unconfirmed","reason":"console_release_unconfirmed"}),
        }
    }
    #[cfg(not(target_os = "linux"))]
    json!({"state":"not_observed","reason":"managed_console_lifecycle_unavailable"})
}

#[cfg(target_os = "linux")]
async fn console_budget_pass(
    app: &App,
    human: i64,
    budget: &crate::interaction::ConsoleBudgetConfig,
    refused_until: &mut std::collections::HashMap<SessionKey, i64>,
) -> Result<()> {
    let cfg = routing::profile(&app.shared)?;
    let Some(profile) = cfg.claude_foreground.as_ref() else {
        return Ok(());
    };
    let live = live_console_inventory(profile).await?;
    let keys = app
        .shared
        .store
        .owned_console_keys(cfg.chat_id, human, &live)?;
    let now = Utc::now().timestamp();
    refused_until.retain(|key, expires| *expires > now && keys.contains(key));
    let available = available_memory_mib()?;
    if keys.len() <= usize::from(budget.max_live) && available >= budget.min_available_mib {
        return Ok(());
    }
    let mut probes = 0;
    for key in keys.into_iter().filter(|key| *key != cfg.entry()) {
        if refused_until.contains_key(&key) {
            continue;
        }
        let Some(target) = app.shared.store.console_budget_target(key, human)? else {
            continue;
        };
        let Some((crate::interaction::ForegroundEngine::Claude, selected)) =
            routing::portable_topic(&app.shared, key)
        else {
            continue;
        };
        if probes == 4 {
            break;
        }
        probes += 1;
        refused_until.insert(key, now + 300);
        let receipt = console_lifecycle(
            selected,
            target.session,
            &target.native,
            &target.workspace,
            "park",
        )
        .await?;
        if receipt["state"] == "parked" {
            tracing::info!(
                topic = key.thread_id,
                available_mib = available,
                "Idle console parked under owner budget"
            );
            break;
        }
        if receipt["state"] == "unconfirmed" {
            tracing::warn!(
                topic = key.thread_id,
                "Console parking exit unconfirmed; no other console stopped in this pass"
            );
            break;
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
async fn run_console_budget(app: App, human: i64, budget: crate::interaction::ConsoleBudgetConfig) {
    if !(1..=128).contains(&budget.max_live) || budget.min_available_mib == 0 {
        tracing::warn!("Invalid resident Claude console budget; no consoles will be parked");
        return;
    }
    let mut interval = tokio::time::interval(Duration::from_secs(60));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut refused_until = std::collections::HashMap::new();
    loop {
        tokio::select! {
            _ = app.shared.shutdown.cancelled() => return,
            _ = interval.tick() => {}
        }
        if let Err(error) = console_budget_pass(&app, human, &budget, &mut refused_until).await {
            tracing::warn!(%error, "Console budget pass could not verify its next action");
        }
    }
}

/// Owner control: 'input circuit list|close TOPIC|check TOPIC'.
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
        _ => bail!("Use input circuit list|close TOPIC|check TOPIC"),
    }
}

/// Owner control: 'input silent list|settle INSTRUCTION REASON'. The messages
/// of the person that were neither taken nor given a status, without their
/// text; one that needs none is settled with a reason, and nothing is sent.
pub(super) fn silent_command(app: &App, human: i64, args: &str) -> Result<Value> {
    let store = &app.shared.store;
    let now = Utc::now();
    if args == "list" {
        let cutoff = store.supervision_cutoff()?;
        let silent = store.silent_originals(human, &cutoff, &now.to_rfc3339(), 64, false)?;
        let silent = silent.iter().map(|original| {
            serde_json::json!({"instruction": original.id, "topic": original.target.thread_id,
                "phase": original.phase, "captured_at": original.captured_at})
        });
        return Ok(serde_json::json!({
            "kind": "silent_originals", "originals": silent.collect::<Vec<_>>()}));
    }
    match args
        .strip_prefix("settle ")
        .and_then(|args| args.split_once(' '))
    {
        Some((id, reason)) => store.silent_settle(human, id, reason, now.timestamp()),
        None => bail!("Use input silent list|settle INSTRUCTION REASON"),
    }
}

#[cfg(target_os = "linux")]
pub(super) async fn check_command(app: &App, topic: &str) -> Result<Value> {
    let cfg = routing::profile(&app.shared)?;
    let thread = topic.trim().trim_start_matches('t').parse::<i64>()?;
    let Some(incident) = app
        .shared
        .store
        .circuits(false)?
        .into_iter()
        .find(|incident| incident.chat_id == cfg.chat_id && incident.thread_id == thread)
    else {
        return Ok(json!({"closed":false,"reason":"no_open_circuit"}));
    };
    check_console(app, cfg.human_id, &incident).await
}

#[cfg(not(target_os = "linux"))]
pub(super) async fn check_command(_app: &App, _topic: &str) -> Result<Value> {
    bail!("Managed console health checks require Linux")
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
        // A relayed message: the receipt shows where the human wrote and in
        // the topic that took it.
        let routes = receipt_routes(topic, &general);
        assert_eq!(
            routes
                .iter()
                .map(|r| (r.thread_id, r.message_id))
                .collect::<Vec<_>>(),
            vec![(46, None), (1, None)]
        );
    }

    /// Refactor, 2026-12-10: a message written in the topic while its own goal
    /// turn ran got "#Refactor: tu mensaje ya entró en el turno en curso (...)"
    /// as a bot reply in the same topic. Its reactions already show that.
    #[test]
    fn a_steer_into_the_topic_the_human_wrote_in_gets_no_text_receipt() {
        let topic = SessionKey {
            chat_id: 5,
            thread_id: 46,
        };
        let own = crate::interaction::ReturnRoute {
            chat_id: 5,
            thread_id: 46,
            message_id: Some(9),
        };
        assert!(receipt_routes(topic, &own).is_empty());
    }

    #[test]
    fn a_message_taken_into_a_running_native_goal_gets_a_visible_receipt() {
        assert_eq!(
            steered_text("Game Mode", W::GoalRound, true),
            "#Game Mode: tu mensaje ya entró en el turno en curso (una ronda de su objetivo)."
        );
        assert!(
            steered_text("Game Mode", W::Other, false)
                .starts_with("#Game Mode: your message is in the running turn")
        );
    }

    #[test]
    fn a_waiting_original_names_what_the_session_is_running() {
        assert_eq!(
            busy_text("General", "queued", W::HumanOriginal, true),
            "#General: recibido; la sesión está con tu mensaje anterior y después sigue con el tuyo."
        );
        assert!(
            busy_text("General", "queued", W::HelperResult, true)
                .contains("está con el resultado que le devolvió otra sesión")
        );
        assert!(busy_text("General", "steering", W::Delegation, true).contains("se lo paso ahora"));
    }

    fn incident(cause: &str, last_failure_at: i64) -> CircuitIncident {
        CircuitIncident {
            id: "i".into(),
            chat_id: 1,
            thread_id: 7,
            producer: "human".into(),
            cause: cause.into(),
            opened_at: last_failure_at - 4,
            last_failure_at,
            failures: 3,
            resolved_at: None,
            resolution: None,
        }
    }

    /// #Refactor, 2026-12-08: a circuit opened at 02:58 by a console waiting
    /// on a dialog announced "viene fallando por acceso o permisos" to a
    /// message at 04:27 whose reply arrived 33 s later.
    #[test]
    fn a_stale_circuit_never_speaks_and_a_recent_one_names_only_known_causes() {
        let now = 10_000;
        assert!(recent_circuit(Some(incident("x", now - 5_340)), now).is_none());
        let recent = recent_circuit(
            Some(incident(
                "not_submitted console_permission_waiting",
                now - 30,
            )),
            now,
        )
        .unwrap();
        let (kind, text) = status_text("Refactor", true, "queued", Some(&recent), None);
        assert_eq!(kind, "circuit_open");
        assert_eq!(
            text,
            "#Refactor: recibido. Los últimos intentos en esta sesión fallaron (la consola de Claude quedó esperando una confirmación); lo intento con tu mensaje y te aviso acá."
        );
        assert!(!text.contains("permisos") && !text.contains("viene fallando"));
        let (_, unknown) = status_text(
            "Refactor",
            true,
            "queued",
            Some(&incident("unclassified", now)),
            None,
        );
        assert!(!unknown.contains('(') && !unknown.contains("unclassified"));
        // Without a recent circuit the ordinary, short status applies.
        let (kind, text) = status_text("Refactor", true, "queued", None, None);
        assert_eq!(kind, "waiting_delivery");
        assert_eq!(
            text,
            "#Refactor: recibido; se lo estoy entregando a la sesión."
        );
    }

    #[test]
    fn statuses_are_short_spanish_lines_without_internal_codes() {
        for phase in ["queued", "retained_unsent", "uncertain", "rejected"] {
            let (_, text) = status_text("T", true, phase, None, None);
            assert!(text.chars().count() <= 120, "{text}");
            assert!(!text.contains('_') && !text.contains("Gateway"), "{text}");
        }
    }

    fn waiting(id: &str, thread: i64, at: i64, steering: bool) -> crate::store::WaitingOriginal {
        crate::store::WaitingOriginal {
            id: id.into(),
            target: SessionKey {
                chat_id: 5,
                thread_id: thread,
            },
            session: thread + 1000,
            captured_at: at,
            steering,
        }
    }

    #[test]
    fn a_waiting_marker_counts_others_than_the_running_root() {
        let rows = [
            waiting("root", 7, 100, false),
            waiting("a", 7, 120, false),
            waiting("b", 7, 110, false),
            waiting("s", 7, 140, true),
            waiting("c", 9, 130, false),
        ];
        let topics = waiting_markers(&rows, |key| (key.thread_id == 7).then(|| "root".to_owned()));
        assert_eq!(
            topics.get(&1007),
            Some(&Waiting {
                queued: 2,
                queued_oldest: Some(110),
                steering: 1,
                steering_oldest: Some(140)
            })
        );
        assert_eq!(
            topics.get(&1009).map(|w| (w.queued, w.steering)),
            Some((1, 0))
        );
        // The running root alone is nobody waiting.
        let only = waiting_markers(&rows[..1], |_| Some("root".to_owned()));
        assert!(only.is_empty());
    }

    #[test]
    fn waiting_markers_are_written_refreshed_and_removed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("markers");
        std::fs::create_dir(&path)?;
        // A marker left by an earlier Gateway is removed on the first pass.
        std::fs::write(path.join("3.json"), "{}")?;
        let mut written = None;
        let mut topics = std::collections::BTreeMap::new();
        sync_markers_in(&mut written, &path, &topics, None, 10, 8)?;
        assert!(!path.join("3.json").exists());
        // Nobody waiting and nothing written: no file system work at all.
        assert_eq!(written, Some(Default::default()));
        topics.insert(
            7,
            Waiting {
                queued: 1,
                queued_oldest: Some(100),
                steering: 1,
                steering_oldest: Some(90),
            },
        );
        sync_markers_in(&mut written, &path, &topics, Some("Ana"), 130, 8)?;
        let value: Value = serde_json::from_slice(&std::fs::read(path.join("7.json"))?)?;
        assert_eq!(value["count"], 2);
        assert_eq!(value["oldestCapturedAt"], 90);
        assert_eq!(value["queuedOldestCapturedAt"], 100);
        assert_eq!(value["observedAt"], 130);
        assert_eq!(value["validUntil"], 138);
        assert_eq!(value["topic"], "7");
        assert_eq!(value["human"], "Ana");
        topics.clear();
        sync_markers_in(&mut written, &path, &topics, None, 132, 8)?;
        assert!(!path.join("7.json").exists());
        Ok(())
    }

    #[test]
    fn an_open_circuit_lets_one_probe_through_after_quiet_time() {
        let settings = crate::interaction::SupervisionConfig::default();
        assert_eq!(settings.status_after_seconds, 10);
        let open = incident("boom", 1_000);
        assert!(!probe_due(&open, 1_030));
        assert!(probe_due(&open, 1_000 + 120));
        // Each failed probe doubles the quiet time, up to an hour.
        let failing = CircuitIncident {
            failures: 5,
            ..open.clone()
        };
        assert!(!probe_due(&failing, 1_000 + 479));
        assert!(probe_due(&failing, 1_000 + 480));
        let storm = CircuitIncident {
            failures: 654,
            ..open
        };
        assert!(!probe_due(&storm, 1_000 + 3_599));
        assert!(probe_due(&storm, 1_000 + 3_600));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn console_health_notices_are_visible_with_telegram_disabled() -> Result<()> {
        let (mut app, _db) = super::super::tests::sample_app();
        let receiver = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let shared = Arc::get_mut(&mut app.shared).unwrap();
        shared.config.telegram.enabled = false;
        shared.telegram = TelegramClient::new(
            "fixture".into(),
            format!("http://{}", receiver.local_addr()?),
        );
        let key = SessionKey::new(100, Some(7));
        shared
            .store
            .ensure_session(key, 100, &shared.session_defaults)?;
        shared
            .store
            .set_session_codex_thread(key, "native-fixture")?;
        let (_, text) = console_health_notice("console_writer_busy", false).unwrap();
        routing::notice_topic(app.shared.clone(), key, text.clone());
        let stream = app.shared.store.integrator_stream_page(
            100,
            0,
            crate::store::INTEGRATOR_STREAM_PAGE,
        )?;
        assert!(stream.to_string().contains(&text));
        assert!(
            tokio::time::timeout(Duration::from_millis(30), receiver.accept())
                .await
                .is_err()
        );
        Ok(())
    }
}
