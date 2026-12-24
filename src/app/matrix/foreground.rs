//! An explicitly selected sibling original through the existing Gateway owner socket.
use super::*;
use crate::app::foreground::{WorkerTurn, execute_worker};
use crate::interaction::{ForegroundEngine, InteractionConfig};
use crate::store::{MatrixAuthor, WeOriginal, WePhase, WeSelection};

pub(super) struct ForegroundRun<'a> {
    pub shared: &'a AppShared,
    pub event: &'a str,
}

impl Drop for ForegroundRun<'_> {
    fn drop(&mut self) {
        self.shared
            .matrix_foreground_runs
            .lock()
            .expect("Matrix foreground mutex poisoned")
            .remove(self.event);
    }
}

pub(super) async fn owner(
    app: &App,
    cfg: &InteractionConfig,
    engine: ForegroundEngine,
    args: &str,
) -> Result<Value> {
    let store = &app.shared.store;
    let (human, entry) = (cfg.human_id, cfg.entry());
    if let Some(id) = args.strip_prefix("status ") {
        return Ok(store.we_status(human, entry, id)?.unwrap_or(Value::Null));
    }
    if let Some(id) = args.strip_prefix("interrupt ") {
        if super::commission::withdraw(app, cfg, id)? {
            return Ok(json!({"event_id":id,"interruption_requested":true}));
        }
        let active = app
            .shared
            .matrix_foreground_runs
            .lock()
            .expect("Matrix foreground mutex poisoned");
        let retained = store.we_status(human, entry, id)?;
        let requested = retained.is_some_and(|status| {
            matches!(
                status["phase"].as_str(),
                Some("starting" | "provider_exposed")
            ) && active.get(id).is_some_and(|(active_engine, cancel)| {
                if *active_engine != engine {
                    return false;
                }
                cancel.cancel();
                true
            })
        });
        return Ok(json!({"event_id":id,"interruption_requested":requested}));
    }
    let Some(raw) = args.strip_prefix("run ") else {
        bail!("Expected run with a selected original, or status or interrupt with its UUID");
    };
    anyhow::ensure!(raw.len() <= 4096, "Bounded Matrix selection required");
    let selected: WeSelection = serde_json::from_str(raw)?;
    let config = cfg
        .matrix_foreground(engine)
        .context("Selected native foreground route is unavailable")?;
    if let Some(conversation) = super::commission::runs_in(app, config)? {
        return super::commission::start(app, cfg, engine, selected, None, conversation).await;
    }
    run_selected(app, cfg, engine, selected, None).await
}

pub(super) async fn run_selected(
    app: &App,
    cfg: &InteractionConfig,
    engine: ForegroundEngine,
    selected: WeSelection,
    input: Option<&crate::store::ConversationInput>,
) -> Result<Value> {
    selected.validate()?;
    let store = &app.shared.store;
    let (human, entry) = (cfg.human_id, cfg.entry());
    if let Some(existing) = store.we_status(human, entry, &selected.event_id)? {
        return Ok(existing);
    }
    anyhow::ensure!(
        !app.shared.engine_flag.old_engine_off(),
        "The old engine is switched off: this Gateway starts no turn"
    );
    let config = cfg
        .matrix_foreground(engine)
        .context("Selected native foreground route is unavailable")?;
    let MatrixDestination::Body {
        being_ref,
        embodiment_id,
    } = &config.transport.source
    else {
        bail!("Native foreground source body required");
    };
    let source = MatrixAuthor {
        being_ref: being_ref.clone(),
        embodiment_id: embodiment_id.clone(),
    };
    anyhow::ensure!(
        !app.shared.shutdown.is_cancelled(),
        "Gateway is shutting down"
    );
    let (observed, body) = authenticate_foreground_body(&config.transport, &source).await?;
    let mut host = json!({"source":source,"body":observed,"original":selected});
    let original: WeOriginal = serde_json::from_value(
        host_command_mode(&config.transport, &host, Some("--we-read")).await?,
    )?;
    anyhow::ensure!(
        original.event_id == selected.event_id
            && original.author == selected.author
            && original.thread_id == selected.thread_id,
        "Matrix host returned another original"
    );
    let standing_identity = match &app.shared.config.identity_prompt {
        Some(identity) if engine == ForegroundEngine::Claude => identity.for_claude(None, &body)?,
        _ => None,
    };
    let text = original.text.clone();
    let id = selected.event_id;
    let cancel = app.shared.shutdown.child_token();
    let attempt = {
        let mut active = app
            .shared
            .matrix_foreground_runs
            .lock()
            .expect("Matrix foreground mutex poisoned");
        let Some(attempt) = store.we_start(
            human, entry, engine, source, observed, original, input, None,
        )?
        else {
            return store
                .we_status(human, entry, &id)?
                .context("Retained original unavailable");
        };
        active.insert(id.clone(), (engine, cancel.clone()));
        attempt
    };
    let foreground = ForegroundRun {
        shared: &app.shared,
        event: &id,
    };
    let mut exposed = false;
    let execution = execute_worker(
        &config.worker_command,
        engine,
        WorkerTurn {
            id: &id,
            session: &attempt.session_id,
            resume: attempt.resume.as_slice(),
            acp_topic: None,
            bounded_acp_resume: None,
            human_original: attempt.human_original,
            native_goal_command: false,
            native_goal_rearm: None,
            routed_human: false,
            routed_host_access: false,
            session_instructions: None,
            standing_identity: standing_identity.as_ref(),
            workspace: None,
            topic_id: None,
            selection: None,
            selected_profile: None,
            output_directory: None,
            history_seed: None,
            continuity_seed: None,
            continuity_history: false,
            interruption: None,
            project_checkpoint: None,
            project_checkpoint_required: false,
            relocation: None,
            text: &text,
            attachments: &[],
            body,
            cancel: &cancel,
            shutdown: &app.shared.shutdown,
            controller: None,
            steering: None,
            acceptance: None,
            progress: None,
            resident: None,
        },
        |prepared| {
            // Order the exposure commit and the operator interruption together.
            let _active = app
                .shared
                .matrix_foreground_runs
                .lock()
                .expect("Matrix foreground mutex poisoned");
            if cancel.is_cancelled() {
                return Ok(false);
            }
            exposed = store.we_transition(
                human,
                entry,
                &attempt,
                WePhase::Starting,
                WePhase::ProviderExposed,
                prepared,
            )?;
            Ok(exposed)
        },
    )
    .await;
    // Close the operator interruption window before a possible signed return.
    drop(foreground);
    let interrupted = cancel.is_cancelled() && !app.shared.shutdown.is_cancelled();
    match (exposed, execution) {
        (false, outcome) => {
            let known = outcome
                .ok()
                .filter(|value| value["phase"] == "not_submitted")
                .and_then(|value| {
                    let reason = value["reason"].as_str()?;
                    (reason.len() <= 128
                        && !reason.is_empty()
                        && reason.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
                    .then(|| json!({"reason":reason}))
                });
            store.we_transition(
                human,
                entry,
                &attempt,
                WePhase::Starting,
                WePhase::Rejected,
                if interrupted {
                    json!({"reason":"interrupted_before_submission"})
                } else {
                    known.unwrap_or_else(|| json!({"reason":"worker_exited_before_exposure"}))
                },
            )?;
        }
        (true, Ok(outcome)) if outcome["phase"] == "completed" => {
            let reply = outcome["text"]
                .as_str()
                .context("Bounded native result required")?;
            let send_id = uuid::Uuid::now_v7().to_string();
            host["text"] = json!(reply);
            host["send_id"] = json!(send_id);
            let can_return = reply.len() <= 16384
                && serde_json::to_vec(&host)?.len() <= 65536
                && !cancel.is_cancelled()
                && store.we_transition(
                    human,
                    entry,
                    &attempt,
                    WePhase::ProviderExposed,
                    WePhase::Returning,
                    json!({"send_id":send_id,"text":reply}),
                )?;
            if can_return {
                let delivery = tokio::select! {
                    biased;
                    _ = app.shared.shutdown.cancelled() => None,
                    result = host_command_mode(&config.transport, &host, Some("--we-return")) => result.ok(),
                };
                let (phase, delivery) = settle_return(delivery, &send_id, &selected.thread_id);
                store.we_transition(human, entry, &attempt, WePhase::Returning, phase, delivery)?;
            } else {
                store.we_transition(
                    human,
                    entry,
                    &attempt,
                    WePhase::ProviderExposed,
                    WePhase::ResultRetained,
                    json!({"text":reply,"reason":"return_not_dispatched"}),
                )?;
            }
        }
        (true, outcome) => {
            let budget_exhausted = outcome.is_ok_and(|value| {
                value["phase"] == "uncertain" && value["reason"] == "claude_budget_exhausted"
            });
            let reason = if interrupted {
                "foreground_interrupted"
            } else if budget_exhausted {
                "claude_budget_exhausted"
            } else {
                "native_result_unconfirmed"
            };
            store.we_transition(
                human,
                entry,
                &attempt,
                WePhase::ProviderExposed,
                WePhase::ProviderUncertain,
                json!({"reason":reason}),
            )?;
        }
    }
    store
        .we_status(human, entry, &id)?
        .context("Retained original unavailable")
}

pub(in crate::app) async fn authenticate_foreground_body(
    transport: &MatrixTransportConfig,
    source: &MatrixAuthor,
) -> Result<(Value, Value)> {
    let observed =
        host_command_mode(transport, &json!({"source":source}), Some("--body-status")).await?;
    let body = worker_body(source, &observed)?;
    Ok((observed, body))
}

/// The body of a foreground turn that starts native work for the paired human.
///
/// Guard behavior, never gate capability: a Matrix body that answers with a
/// different identity or a failed integrity still stops the turn, but one that
/// does not answer within the host deadline (or whose host command cannot
/// start) does not keep the daimon from answering its human. The turn then
/// proceeds with the body Matrix last authenticated for this exact being and
/// embodiment, and its Matrix capabilities are unavailable for that turn: the
/// Matrix tools report their own failures. Without a retained authenticated
/// body the turn fails as before.
pub(in crate::app) async fn foreground_turn_body(
    store: &crate::store::Store,
    transport: &MatrixTransportConfig,
    source: &MatrixAuthor,
) -> Result<Value> {
    let observed =
        host_command_mode(transport, &json!({"source":source}), Some("--body-status")).await;
    turn_body(source, observed, || {
        store.last_authenticated_body(&source.being_ref, &source.embodiment_id)
    })
}

fn turn_body(
    source: &MatrixAuthor,
    observed: Result<Value>,
    retained: impl FnOnce() -> Result<Option<Value>>,
) -> Result<Value> {
    let error = match observed {
        Ok(status) => return worker_body(source, &status),
        Err(error) => error,
    };
    // A non-zero exit can be the host's own identity or integrity refusal, so
    // only a silent or unstartable host counts as unavailable.
    if !matches!(
        error.downcast_ref::<InboxFailure>(),
        Some(InboxFailure::AdapterDeadline | InboxFailure::AdapterUnavailable)
    ) {
        return Err(error);
    }
    let Some(body) = retained()?.filter(|body| retained_body(source, body)) else {
        return Err(
            error.context("Matrix body status unavailable and no authenticated body is retained")
        );
    };
    tracing::warn!(
        being_ref = %source.being_ref,
        embodiment_id = %source.embodiment_id,
        error = %format!("{error:#}"),
        "Matrix body status unavailable: the turn proceeds with the last authenticated body; Matrix capabilities are unavailable for this turn"
    );
    Ok(body)
}

/// A retained body has exactly the shape `worker_body` produces for this source.
fn retained_body(source: &MatrixAuthor, body: &Value) -> bool {
    body.as_object().is_some_and(|fields| fields.len() == 4)
        && body["beingRef"] == source.being_ref
        && body["embodimentId"] == source.embodiment_id
        && body["incarnationId"]
            .as_str()
            .is_some_and(|value| !value.is_empty() && value.len() <= 240)
        && body["manifestHash"].as_str().is_some_and(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

fn worker_body(source: &MatrixAuthor, status: &Value) -> Result<Value> {
    let observed = &status["local_origin"];
    anyhow::ensure!(
        status["schema"] == "dm.runtime.status/v1"
            && status["integrity"] == "ok"
            && status["being_ref"] == source.being_ref
            && observed["embodiment_id"] == source.embodiment_id
            && observed["incarnation_id"]
                .as_str()
                .is_some_and(|value| !value.is_empty() && value.len() <= 240)
            && status["manifest_hash"]
                .as_str()
                .is_some_and(|value| value.len() == 64
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
        "Authenticated Matrix body differs from the foreground selection"
    );
    Ok(
        json!({"beingRef":source.being_ref,"embodimentId":source.embodiment_id,
        "incarnationId":observed["incarnation_id"],"manifestHash":status["manifest_hash"]}),
    )
}

/// The answer a body signed, as the body it was sent to has it: the exact
/// message its delivery names, with that delivery's receipt.
pub(super) async fn signed_reply(
    sender: &MatrixTransportConfig,
    by: &str,
    thread: &str,
    delivery: &Value,
    cursor: Option<String>,
) -> Result<WeOriginal> {
    let named = |field: &str| {
        delivery[field]
            .as_str()
            .filter(|raw| uuid::Uuid::parse_str(raw).is_ok_and(|id| id.to_string() == *raw))
            .map(str::to_owned)
    };
    let selection = WeSelection {
        event_id: named("message_id").context("Missing signed reply identity")?,
        author: by.to_owned(),
        thread_id: thread.to_owned(),
        cursor,
    };
    let receipt = named("receipt_event_id").context("Missing signed reply receipt")?;
    let source = super::body_of(sender)?;
    let (observed, _) = authenticate_foreground_body(sender, &source).await?;
    let reply: WeOriginal = serde_json::from_value(
        host_command_mode(
            sender,
            &json!({"source":source,"body":observed,"original":selection}),
            Some("--we-read"),
        )
        .await?,
    )?;
    anyhow::ensure!(
        reply.schema == "daimon-gateway.matrix-we-original/v1"
            && reply.event_id == selection.event_id
            && reply.author == selection.author
            && reply.thread_id == selection.thread_id
            && reply.receipt_event_id == receipt
            && !reply.text.trim().is_empty()
            && reply.text.len() <= 16384,
        "Authenticated Matrix reply differs from the selected return",
    );
    Ok(reply)
}

pub(super) fn settle_return(
    outcome: Option<Value>,
    send_id: &str,
    thread: &str,
) -> (WePhase, Value) {
    fn uuid_field(value: &Value) -> bool {
        value
            .as_str()
            .is_some_and(|text| uuid::Uuid::parse_str(text).is_ok_and(|id| id.to_string() == text))
    }
    let mut result = json!({"reason":"author_receipt_unconfirmed"});
    if let Some(value) = outcome.filter(|value| {
        value["schema"] == "daimon-gateway.matrix-we-return/v1"
            && value["request_id"] == send_id
            && value["thread_id"] == thread
            && uuid_field(&value["message_id"])
            && value["message_hash"].as_str().is_some_and(|hash| {
                hash.len() == 64
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
    }) {
        result["message_id"] = value["message_id"].clone();
        result["message_hash"] = value["message_hash"].clone();
        if value["state"] == "delivered" && uuid_field(&value["receipt_event_id"]) {
            return (
                WePhase::Delivered,
                json!({"message_id":value["message_id"],
                "message_hash":value["message_hash"],"receipt_event_id":value["receipt_event_id"]}),
            );
        }
    }
    (WePhase::ReturnUncertain, result)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn source() -> MatrixAuthor {
        MatrixAuthor {
            being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
            embodiment_id: "embodiment:claude".into(),
        }
    }

    fn body(source: &MatrixAuthor, incarnation: &str) -> Value {
        json!({"beingRef":source.being_ref,"embodimentId":source.embodiment_id,
            "incarnationId":incarnation,"manifestHash":"c".repeat(64)})
    }

    fn status(source: &MatrixAuthor, integrity: &str) -> Value {
        json!({"schema":"dm.runtime.status/v1","integrity":integrity,
            "being_ref":source.being_ref,"manifest_hash":"c".repeat(64),
            "local_origin":{"embodiment_id":source.embodiment_id,"incarnation_id":"live"}})
    }

    fn transport(command: &[&str], timeout_seconds: u64) -> MatrixTransportConfig {
        let source = source();
        MatrixTransportConfig {
            command: command.iter().map(|part| (*part).to_owned()).collect(),
            source: MatrixDestination::Body {
                being_ref: source.being_ref,
                embodiment_id: source.embodiment_id,
            },
            timeout_seconds,
            native_funding_binding: None,
            native_attention_host_restrictions: Default::default(),
            native_host_restrictions: None,
        }
    }

    #[test]
    fn an_answered_status_selects_the_live_body_and_keeps_its_checks() {
        let source = source();
        let unused = || -> Result<Option<Value>> { panic!("retained body read") };
        assert_eq!(
            turn_body(&source, Ok(status(&source, "ok")), unused).unwrap(),
            body(&source, "live")
        );
        // An answer that contradicts the selection never falls back.
        let retained = || Ok(Some(body(&source, "earlier")));
        assert!(turn_body(&source, Ok(status(&source, "failed")), retained).is_err());
        let mut foreign = status(&source, "ok");
        foreign["being_ref"] = json!("dm:being:v1:other");
        assert!(turn_body(&source, Ok(foreign), retained).is_err());
    }

    #[test]
    fn only_a_silent_or_unstartable_host_falls_back_to_the_retained_body() {
        let source = source();
        let retained = || Ok(Some(body(&source, "earlier")));
        for failure in [
            InboxFailure::AdapterDeadline,
            InboxFailure::AdapterUnavailable,
        ] {
            assert_eq!(
                turn_body(
                    &source,
                    Err(anyhow::anyhow!("host").context(failure)),
                    retained
                )
                .unwrap(),
                body(&source, "earlier")
            );
        }
        // A non-zero exit may be the host's own identity or integrity refusal.
        for failure in [
            InboxFailure::AdapterOutcomeUnconfirmed,
            InboxFailure::InvalidAdapterResponse,
        ] {
            assert!(
                turn_body(
                    &source,
                    Err(anyhow::anyhow!("host").context(failure)),
                    retained
                )
                .is_err()
            );
        }
        let deadline = || Err(anyhow::anyhow!("host").context(InboxFailure::AdapterDeadline));
        assert!(turn_body(&source, deadline(), || Ok(None)).is_err());
        let mut foreign = body(&source, "earlier");
        foreign["embodimentId"] = json!("embodiment:codex");
        assert!(turn_body(&source, deadline(), || Ok(Some(foreign))).is_err());
        let mut widened = body(&source, "earlier");
        widened["extra"] = json!(true);
        assert!(turn_body(&source, deadline(), || Ok(Some(widened))).is_err());
        let mut short = body(&source, "earlier");
        short["manifestHash"] = json!("selected");
        assert!(turn_body(&source, deadline(), || Ok(Some(short))).is_err());
    }

    #[tokio::test]
    async fn a_host_past_its_deadline_is_unavailable_and_a_refusal_is_not() {
        let source = source();
        let retained = || Ok(Some(body(&source, "earlier")));
        let silent = transport(&["/bin/sh", "-c", "sleep 5"], 1);
        let observed =
            host_command_mode(&silent, &json!({"source":source}), Some("--body-status")).await;
        assert_eq!(
            turn_body(&source, observed, retained).unwrap(),
            body(&source, "earlier")
        );
        let refused = transport(&["/bin/sh", "-c", "cat >/dev/null; exit 1"], 5);
        let observed =
            host_command_mode(&refused, &json!({"source":source}), Some("--body-status")).await;
        assert!(turn_body(&source, observed, retained).is_err());
    }
}
