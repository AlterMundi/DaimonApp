//! Delivery of late originals packets (see `store::late_originals`).
//!
//! Originals retained longer than the late threshold, and the backlog left
//! from before Gateway delivered originals by itself, reach their session once
//! as one attributed packet of historical context. Each packet goes through the
//! ordinary dispatch path: a busy session receives it at the next boundary, a
//! fenced or held topic is skipped, and a known-unsent packet is requeued with
//! the same backoff as an original. Nothing is replayed and nothing issues a
//! Stop.
use super::*;
use crate::store::{LateHeader, LateWindow};
use serde_json::{Value, json};

/// The most packets one topic receives in one pass.
const MAX_PACKETS_PER_PASS: usize = 8;

fn settings(app: &App) -> crate::interaction::OriginalDeliveryConfig {
    app.shared
        .config
        .interaction
        .as_ref()
        .map(|cfg| cfg.original_delivery.clone())
        .unwrap_or_default()
}

/// Captures older than this instant go in a late packet.
pub(super) fn late_before(app: &App) -> String {
    let after = settings(app).late_after_seconds.max(1) as i64;
    (Utc::now() - chrono::Duration::seconds(after)).to_rfc3339()
}

/// The backlog window: everything captured before automatic delivery began,
/// plus whatever has already waited past the late threshold.
fn backlog_before(app: &App) -> Result<String> {
    let late = late_before(app);
    let activated = app
        .shared
        .store
        .bot_state_value("original_delivery_activated_at")?
        .unwrap_or_else(|| Utc::now().to_rfc3339());
    let later = |a: &str, b: &str| -> Result<String> {
        let x = chrono::DateTime::parse_from_rfc3339(a)?;
        let y = chrono::DateTime::parse_from_rfc3339(b)?;
        Ok(if x >= y { a } else { b }.to_owned())
    };
    later(&late, &activated)
}

fn first_line(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or_default().trim();
    let mut out: String = line.chars().take(140).collect();
    if out.len() < line.len() || text.trim().lines().nth(1).is_some() {
        out.push('…');
    }
    out
}

/// Admit and dispatch late packets. `only` restricts the pass to one topic.
pub(super) async fn deliver(
    app: &App,
    human: i64,
    window: LateWindow<'_>,
    only: Option<SessionKey>,
    mode: &str,
) -> Result<Vec<Value>> {
    let cfg = routing::profile(&app.shared)?;
    anyhow::ensure!(cfg.human_id == human, "Late packet owner mismatch");
    let settings = settings(app);
    let header = LateHeader {
        spanish: matches!(
            app.shared.config.telegram.human_request_language,
            crate::config::HumanRequestLanguage::Es
        ),
        human: settings.human_name.as_deref(),
    };
    let store = &app.shared.store;
    let mut report = Vec::new();
    for session in store.late_original_sessions(human, window)? {
        if only.is_some_and(|key| key != session.target) {
            continue;
        }
        let mut entry = json!({"topic": session.target.thread_id,
            "label": routing::label(&app.shared, session.target), "title": session.title,
            "originals": session.originals, "first_captured_at": session.first,
            "last_captured_at": session.last});
        if mode == "automatic" && super::silence::automatic_held(&app.shared, session.target) {
            entry["outcome"] = json!("circuit_open");
            report.push(entry);
            continue;
        }
        if !routing::enrolled(&app.shared, session.target) {
            entry["outcome"] = json!("target_not_enrolled");
            report.push(entry);
            continue;
        }
        let Some((engine, worker)) = routing::portable_topic(&app.shared, session.target) else {
            entry["outcome"] = json!("not_a_portable_topic");
            report.push(entry);
            continue;
        };
        #[cfg(target_os = "linux")]
        if engine == crate::interaction::ForegroundEngine::Claude
            && let Some(resident) = worker.resident_worker.as_ref()
            && let Some(boundary) =
                foreground::repair_claude_writer_boundary(app, resident, session.session, human)
                    .await
        {
            tracing::info!(
                session = session.session,
                boundary,
                "Restored a retired Claude writer boundary"
            );
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (engine, worker);
        let mut packets = Vec::new();
        let mut delivered = 0;
        while packets.len() < MAX_PACKETS_PER_PASS {
            let Some((instruction, ids)) =
                store.claim_late_packet(&cfg, session.target, window, header, mode)?
            else {
                break;
            };
            delivered += ids.len();
            let dispatch = match routing::dispatch(app, &instruction.id, human).await {
                Ok(()) => "dispatched",
                Err(error) => {
                    tracing::warn!(%error, instruction = instruction.id, "Late packet waits for its receiver");
                    store.interaction_unfinished(&instruction.id, human)?;
                    store.original_delivery_attempt(&instruction.id, "receiver_unavailable")?;
                    "retained_for_retry"
                }
            };
            packets.push(json!({"instruction": instruction.id, "originals": ids.len(), "dispatch": dispatch}));
        }
        entry["delivered_as_late_context"] = json!(delivered);
        entry["packets"] = json!(packets);
        entry["outcome"] = json!(if delivered > 0 {
            "admitted"
        } else {
            "fenced_or_held"
        });
        report.push(entry);
    }
    Ok(report)
}

/// Requeue known-unsent packets whose receiver was unavailable.
pub(super) async fn retry(app: &App, human: i64) -> Result<()> {
    let store = &app.shared.store;
    for (id, key) in store.late_packets_unsent(human)? {
        if super::silence::automatic_held(&app.shared, key) {
            continue;
        }
        if !routing::enrolled(&app.shared, key) {
            store.original_delivery_attempt(&id, "target_not_enrolled")?;
            continue;
        }
        let outcome = match store.late_packet_requeue(&id, human) {
            Ok(true) => match routing::dispatch(app, &id, human).await {
                Ok(()) => "requeued".to_owned(),
                Err(error) => {
                    tracing::debug!(%error, instruction = id, "Late packet still waits for its receiver");
                    store.interaction_unfinished(&id, human)?;
                    "receiver_unavailable".to_owned()
                }
            },
            Ok(false) => "waiting_for_receiver".to_owned(),
            Err(error) => {
                tracing::debug!(%error, instruction = id, "Late packet still waits for its receiver");
                "receiver_unavailable".to_owned()
            }
        };
        store.original_delivery_attempt(&id, &outcome)?;
    }
    Ok(())
}

/// One automatic pass: originals captured since activation that waited past
/// the late threshold, then any packet still waiting for its receiver.
pub(super) async fn tick(app: &App, human: i64, cutoff: &str) -> Result<()> {
    let before = late_before(app);
    deliver(
        app,
        human,
        LateWindow {
            since: Some(cutoff),
            before: &before,
        },
        None,
        "automatic",
    )
    .await?;
    retry(app, human).await
}

/// Owner control: `input late-originals preview|deliver [TOPIC]`.
pub(super) async fn command(app: &App, human: i64, args: &str) -> Result<Value> {
    let mut words = args.split_whitespace();
    let verb = words.next().unwrap_or_default();
    let only = words
        .next()
        .map(|topic| {
            let cfg = routing::profile(&app.shared)?;
            let thread = topic.trim_start_matches('t').parse::<i64>()?;
            Ok::<_, anyhow::Error>(SessionKey::new(cfg.chat_id, Some(thread)))
        })
        .transpose()?;
    anyhow::ensure!(
        words.next().is_none(),
        "Use input late-originals preview|deliver [TOPIC]"
    );
    let before = backlog_before(app)?;
    let window = LateWindow {
        since: None,
        before: &before,
    };
    match verb {
        "preview" => {
            let store = &app.shared.store;
            let mut topics = Vec::new();
            for session in store.late_original_sessions(human, window)? {
                if only.is_some_and(|key| key != session.target) {
                    continue;
                }
                let items: Vec<Value> = store
                    .late_originals(human, session.session, window)?
                    .into_iter()
                    .map(|item| {
                        json!({"id": item.id, "captured_at": item.captured_at,
                        "line": first_line(&item.text)})
                    })
                    .collect();
                topics.push(json!({"topic": session.target.thread_id,
                    "label": routing::label(&app.shared, session.target), "title": session.title,
                    "enrolled": routing::enrolled(&app.shared, session.target),
                    "portable": routing::portable_topic(&app.shared, session.target).is_some(),
                    "originals": items}));
            }
            Ok(
                json!({"kind": "late_originals_preview", "captured_before": before, "topics": topics}),
            )
        }
        "deliver" => Ok(
            json!({"kind": "late_originals_delivery", "captured_before": before,
            "topics": deliver(app, human, window, only, "backlog").await?}),
        ),
        _ => bail!("Use input late-originals preview|deliver [TOPIC]"),
    }
}
