//! Gateway's own account of a delivery step it could not finish.
//!
//! A failed turn used to collapse into `Value::Null` and a generic bubble.
//! Gateway knows more than the human at that point: which stage failed, how
//! sure it is about native exposure, and what it does next. That account is
//! kept with the original (`$.gateway_failure`) and drives the human notice
//! and the owner status. The cause is a coarse class; the raw error text stays
//! in the local store and is never shown to the human.
use serde_json::{Value, json};

use super::TransportPhase;

/// Key of the structured failure inside a worker outcome.
pub(crate) const OUTCOME_KEY: &str = "gatewayFailure";
const DETAIL_LIMIT: usize = 300;

/// A worker outcome that carries Gateway's account of its own failure in
/// place of the former `Value::Null`. Every other outcome field stays absent,
/// so `outcome["phase"]` checks keep their meaning.
pub(crate) fn outcome(stage: &str, error: &anyhow::Error) -> Value {
    let detail: String = format!("{error:#}").chars().take(DETAIL_LIMIT).collect();
    json!({ OUTCOME_KEY: {"stage": stage, "cause": classify(&detail), "detail": detail} })
}

/// The former null outcome or its structured replacement.
pub(crate) fn failed(outcome: &Value) -> bool {
    outcome.is_null() || outcome.get(OUTCOME_KEY).is_some_and(Value::is_object)
}

/// A coarse, human-safe cause class, or `None` when Gateway does not know.
/// This reads Gateway's own error text, never model or peer output.
pub(crate) fn classify(detail: &str) -> Option<&'static str> {
    let text = detail.to_ascii_lowercase();
    let has = |needle: &str| text.contains(needle);
    Some(if has("cancelled") || has("canceled") || has("shutdown") {
        "gateway_restart"
    } else if has("timed out") || has("timeout") || has("deadline") || has("elapsed") {
        "timeout"
    } else if has("authenticat") || has("signed body") || has("integrity") {
        "body_authentication"
    } else if has("changed") {
        "selection_changed"
    } else if has("broken pipe")
        || has("spawn")
        || has("exited")
        || has("closed")
        || has("eof")
        || has("connection")
        || has("no such file")
    {
        "worker_process"
    } else {
        return None;
    })
}

/// What a failure record is decided from. Every writer hands over this, never
/// a certainty of its own.
pub(crate) struct Exposure<'a> {
    pub phase: TransportPhase,
    /// The native session accepted the input.
    pub accepted: bool,
    /// Nothing says that a rejected input reached the session, and no resident
    /// attempt could have written it.
    pub never_exposed: bool,
    /// The record the input already holds.
    pub settled: Option<&'a Value>,
}

/// How sure Gateway is about the native exposure of one turn at its failure:
/// the only decision there is. What this turn's record already says is never
/// lowered by a later failure that knows less.
pub(crate) fn certainty(exposure: &Exposure<'_>, local_turn: Option<i64>) -> &'static str {
    let now = match exposure.phase {
        _ if exposure.accepted => "accepted",
        TransportPhase::Queued | TransportPhase::RetainedUnsent => "not_submitted",
        TransportPhase::Accepted => "accepted",
        TransportPhase::Rejected if exposure.never_exposed => "refused_before_work",
        TransportPhase::Cancelled => "cancelled",
        TransportPhase::Rejected
        | TransportPhase::Submitting
        | TransportPhase::Steering
        | TransportPhase::Uncertain => "possibly_submitted",
    };
    let settled = exposure
        .settled
        .filter(|record| local_turn.is_some() && record["local_turn"].as_i64() == local_turn)
        .and_then(|record| record["certainty"].as_str());
    match (settled, now) {
        (Some("accepted"), _) => "accepted",
        (Some("possibly_submitted"), now) if now != "accepted" => "possibly_submitted",
        _ => now,
    }
}

/// The retained record: stage, cause when known, certainty and the local
/// detail. The next action is derived from the current phase when it is read.
pub(crate) fn record(
    stage: &str,
    cause: Option<&str>,
    detail: &str,
    exposure: &Exposure<'_>,
    local_turn: Option<i64>,
) -> Value {
    json!({
        "stage": stage,
        "cause": cause,
        "certainty": certainty(exposure, local_turn),
        "local_turn": local_turn,
        "detail": detail.chars().take(DETAIL_LIMIT).collect::<String>(),
        "at": chrono::Utc::now().to_rfc3339(),
    })
}

/// What Gateway does next for one original, from its current receipts.
pub(crate) fn next_action(
    phase: &str,
    accepted: bool,
    preparation_failure: Option<&str>,
    late: bool,
    publication: &str,
) -> &'static str {
    match phase {
        _ if late => "delivered_as_late_context",
        "retained_unsent" if preparation_failure == Some("claude_resume_session_missing") => {
            "human_selects_new_session"
        }
        "retained_unsent" => "gateway_redelivers_automatically",
        "queued" | "submitting" | "steering" => "in_progress",
        "accepted" | "uncertain" if publication == "published" => "none",
        "accepted" | "uncertain" if publication == "uncertain" => {
            "publication_uncertain_not_repeated"
        }
        "accepted" | "uncertain" if publication == "partial" => "publish_remaining_parts",
        "accepted" => "publish_pending_reply",
        "uncertain" if accepted => "recover_native_reply_without_replay",
        "uncertain" => "kept_uncertain_never_replayed",
        "rejected" => "held_until_provider_capacity",
        "cancelled" => "none",
        _ => "inspect",
    }
}

/// Which notice an original gets: what Gateway will really do with it decides,
/// and how sure it is about the exposure only says the rest.
pub(crate) fn notice_kind<'a>(next_action: &str, certainty: &'a str) -> &'a str {
    match next_action {
        "gateway_redelivers_automatically" | "delivered_as_late_context" => "not_submitted",
        "automatic_delivery_disabled" => "delivery_disabled",
        "waits_until_the_session_takes_another_message" => "delivery_stopped",
        "continues_after_quota_reset" => "quota_continues",
        "human_sends_it_again" | "retained_without_automatic_delivery" => "refused_before_work",
        "human_selects_new_session" => "session_missing",
        "kept_uncertain_never_replayed" => "possibly_submitted",
        _ => certainty,
    }
}

/// The plain notice for a human original whose turn failed. One sentence on
/// what happened, one on what Gateway does; never internal detail.
pub(crate) fn human_text(
    spanish: bool,
    topic: &str,
    kind: &str,
    cause: Option<&str>,
    quota_resets_at: Option<i64>,
) -> String {
    let because = |es: bool| -> &'static str {
        match (cause, es) {
            (Some("gateway_restart"), true) => " (Gateway se reinició)",
            (Some("gateway_restart"), false) => " (Gateway restarted)",
            (Some("timeout"), true) => " (la sesión no respondió a tiempo)",
            (Some("timeout"), false) => " (the session did not answer in time)",
            (Some("body_authentication"), true) => {
                " (no se pudo verificar la identidad del cuerpo)"
            }
            (Some("body_authentication"), false) => " (the body identity could not be verified)",
            (Some("selection_changed"), true) => " (cambió la sesión o la configuración del topic)",
            (Some("selection_changed"), false) => " (the topic's session or settings changed)",
            (Some("worker_process"), true) => " (se cortó el proceso de la sesión)",
            (Some("worker_process"), false) => " (the session process stopped)",
            _ => "",
        }
    };
    let cause = because(spanish);
    match (kind, spanish) {
        ("not_submitted", true) => format!(
            "#{topic}: tu mensaje quedó guardado y todavía no llegó a la sesión{cause}. Gateway lo entrega solo apenas la sesión pueda recibirlo. No hace falta que lo reenvíes."
        ),
        ("not_submitted", false) => format!(
            "#{topic}: your message is saved and has not reached the session yet{cause}. Gateway delivers it by itself as soon as the session can take it. There is no need to resend it."
        ),
        ("delivery_disabled", true) => format!(
            "#{topic}: tu mensaje quedó guardado y no llegó a la sesión{cause}. La entrega automática está desactivada; hace falta reintentarlo desde el control del dueño."
        ),
        ("delivery_disabled", false) => format!(
            "#{topic}: your message is saved and did not reach the session{cause}. Automatic delivery is disabled; the owner control can retry it."
        ),
        ("delivery_stopped", true) => format!(
            "#{topic}: tu mensaje quedó guardado, pero después de varios intentos seguidos la sesión no pudo recibirlo y Gateway dejó de probar. Cuando la sesión vuelva a tomar un mensaje, Gateway entrega también este, con la hora en que lo escribiste."
        ),
        ("delivery_stopped", false) => format!(
            "#{topic}: your message is saved, but after several attempts in a row the session could not take it, and Gateway stopped trying. Once the session takes a message again, Gateway delivers this one too, with the time you wrote it."
        ),
        // Only what holds whatever comes next: the continuation is scheduled
        // now, and it may still not happen, so the way out goes with it.
        ("quota_continues", _) => {
            let from = quota_resets_at
                .unwrap_or_default()
                .max(chrono::Utc::now().timestamp());
            let at = chrono::DateTime::from_timestamp(from + 3600, 0)
                .map(crate::limits::people_time)
                .map(|at| at.format("%d/%m %H:%M").to_string())
                .unwrap_or_default();
            if spanish {
                format!(
                    "#{topic}: se terminó el cupo antes de que la sesión trabajara en tu mensaje. Por ahora no hace falta que lo envíes de nuevo: la tarea quedó programada para seguir por su cuenta cuando haya cupo. Si el {at} (hora de Argentina) no hay respuesta, escribí acá de nuevo."
                )
            } else {
                format!(
                    "#{topic}: the quota ran out before the session worked on your message. There is no need to send it again for now: the task is scheduled to go on by itself once there is quota. If there is no answer by {at} (Argentina time), write here again."
                )
            }
        }
        ("session_missing", true) => format!(
            "#{topic}: tu mensaje quedó guardado y no llegó a la sesión, que ya no está disponible. No se envía solo a una sesión nueva: si querés seguir en una, usá /new en ese topic y contale qué querés retomar."
        ),
        ("session_missing", false) => format!(
            "#{topic}: your message is saved and did not reach the session, which is no longer available. It is not sent to a new session by itself: to go on in one, use /new in that topic and say what to resume."
        ),
        // Proven unsent, but no path delivers it again: only the person can.
        ("refused_before_work", true) => format!(
            "#{topic}: tu mensaje quedó guardado, pero no llegó a la sesión{cause} y no se entrega solo. Hace falta que lo envíes de nuevo."
        ),
        ("refused_before_work", false) => format!(
            "#{topic}: your message is saved, but it did not reach the session{cause} and is not delivered by itself. Please send it again."
        ),
        ("accepted", true) => format!(
            "#{topic}: la sesión recibió tu mensaje, pero Gateway perdió el seguimiento del turno{cause}. No lo reenvío para no duplicar efectos; si la sesión dejó una respuesta, la recupero y la publico acá."
        ),
        ("accepted", false) => format!(
            "#{topic}: the session received your message, but Gateway lost track of the turn{cause}. It is not resent, to avoid duplicate effects; if the session left a reply, Gateway recovers it and posts it here."
        ),
        (_, true) => format!(
            "#{topic}: no puedo confirmar si la sesión recibió tu mensaje{cause}. No lo reenvío para no duplicar efectos. Tu mensaje quedó guardado."
        ),
        (_, false) => format!(
            "#{topic}: Gateway cannot confirm whether the session received your message{cause}. It is not resent, to avoid duplicate effects. Your message is saved."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_outcome_keeps_phase_checks_and_classifies_the_cause() {
        let error = anyhow::anyhow!("Routed worker cancelled");
        let value = outcome("native_turn", &error);
        assert!(failed(&value));
        assert!(failed(&Value::Null));
        assert!(!failed(&json!({"phase":"completed"})));
        assert!(value["phase"].is_null());
        assert_eq!(value[OUTCOME_KEY]["cause"], "gateway_restart");
        assert_eq!(classify("worker timed out after 30s"), Some("timeout"));
        assert_eq!(
            classify("Selected topic session changed"),
            Some("selection_changed")
        );
        assert_eq!(classify("something odd"), None);
        let long = anyhow::anyhow!("x".repeat(2000));
        assert_eq!(
            outcome("native_turn", &long)[OUTCOME_KEY]["detail"]
                .as_str()
                .unwrap()
                .len(),
            DETAIL_LIMIT
        );
    }

    #[test]
    fn certainty_follows_the_native_exposure_receipt() {
        use TransportPhase as P;
        let decide = |phase, accepted, never_exposed, settled: Option<(&str, i64)>| {
            let settled = settled.map(|(c, turn)| json!({"certainty": c, "local_turn": turn}));
            let exposure = Exposure {
                phase,
                accepted,
                never_exposed,
                settled: settled.as_ref(),
            };
            certainty(&exposure, Some(5))
        };
        assert_eq!(decide(P::Queued, false, false, None), "not_submitted");
        assert_eq!(
            decide(P::Submitting, false, false, None),
            "possibly_submitted"
        );
        assert_eq!(decide(P::Submitting, true, false, None), "accepted");
        assert_eq!(decide(P::Uncertain, true, false, None), "accepted");
        assert_eq!(
            decide(P::Rejected, false, true, None),
            "refused_before_work"
        );
        assert_eq!(
            decide(P::Rejected, false, false, None),
            "possibly_submitted"
        );
        // What the same turn already says stays or rises, never falls; an
        // earlier turn's record decides nothing about a new one.
        for phase in [
            P::Queued,
            P::RetainedUnsent,
            P::Rejected,
            P::Cancelled,
            P::Uncertain,
        ] {
            for settled in ["possibly_submitted", "accepted"] {
                assert_eq!(decide(phase, false, true, Some((settled, 5))), settled);
            }
            assert_eq!(
                decide(phase, false, true, Some(("accepted", 4))),
                decide(phase, false, true, None)
            );
        }
        assert_eq!(
            decide(P::Uncertain, true, false, Some(("possibly_submitted", 5))),
            "accepted"
        );
        assert_eq!(
            next_action("retained_unsent", false, None, false, "not_started"),
            "gateway_redelivers_automatically"
        );
        assert_eq!(
            next_action("uncertain", true, None, false, "pending"),
            "recover_native_reply_without_replay"
        );
        assert_eq!(
            next_action("uncertain", false, None, false, "not_started"),
            "kept_uncertain_never_replayed"
        );
        assert_eq!(
            next_action("accepted", true, None, false, "partial"),
            "publish_remaining_parts"
        );
        assert_eq!(
            next_action("accepted", true, None, false, "published"),
            "none"
        );
    }

    #[test]
    fn human_text_names_what_happens_next_without_internal_detail() {
        let text = human_text(true, "Diseño", "accepted", Some("worker_process"), None);
        assert!(text.contains("No lo reenvío"), "{text}");
        assert!(!text.contains("/interaction"));
        let text = human_text(false, "Design", "not_submitted", None, None);
        assert!(text.contains("delivers it by itself"), "{text}");
        let text = human_text(true, "Diseño", "possibly_submitted", Some("timeout"), None);
        assert!(
            text.contains("no puedo confirmar") && text.contains("a tiempo"),
            "{text}"
        );
    }
}
