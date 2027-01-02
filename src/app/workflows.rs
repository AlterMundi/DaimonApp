//! Explicit integrator progression and source-only worker reads. No model wakeup.
use super::*;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    workflow: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Advance {
    workflow: String,
    revision: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Finish {
    workflow: String,
    revision: String,
    checkpoint: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Supersede {
    workflow: String,
    revision: String,
    input_ref: crate::interaction::InputReference,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    question: String,
    revision: String,
    #[serde(default)]
    offset: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Part {
    workflow: String,
    step: String,
    revision: String,
    #[serde(default)]
    offset: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttentionSource {
    return_id: String,
    revision: String,
    #[serde(default)]
    offset: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MatrixReported {
    message_id: String,
    revision: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttentionReported {
    return_id: String,
    revision: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HeartbeatSource {
    return_id: String,
    source: String,
    revision: String,
    #[serde(default)]
    offset: usize,
}

/// Observe the loaded receiver policy separately from retained delivery effects.
pub(super) fn view(app: &App, human: i64, entry: SessionKey) -> Result<Value> {
    let cfg = super::routing::profile(&app.shared)?;
    let mut value = app
        .shared
        .store
        .interaction_workflow_attention(human, entry)?;
    value["automatic_native_return"] =
        json!(cfg.human_id == human && cfg.entry() == entry && cfg.native_workflow_returns);
    value["automatic_routed_native_return"] =
        json!(cfg.human_id == human && cfg.entry() == entry && cfg.native_routed_returns);
    value["native_return_meaning"] = json!(
        "Configured delivery policy and retained outcomes, not incorporation, completion or hearing. Unknown submission must not be replayed."
    );
    Ok(value)
}

pub(super) async fn tool(
    app: &App,
    key: SessionKey,
    human: i64,
    request: &crate::execution::ToolInvocation,
    operation: &str,
    arguments: Value,
    closed: &CancellationToken,
) -> Result<Value> {
    if closed.is_cancelled() {
        bail!("Workflow tool request closed");
    }
    let store = &app.shared.store;
    if operation == "workflow_result" {
        let args: Part = serde_json::from_value(arguments)?;
        return store.interaction_workflow_result(
            human,
            key,
            &request.native_session,
            &args.workflow,
            &args.step,
            &args.revision,
            args.offset,
        );
    }
    super::support::tool_owner(&app.shared, key, human, &request.native_session)?;
    match operation {
        "alerts_repair" => {
            super::private_projection::tool(
                app,
                key,
                human,
                request,
                arguments,
                closed,
                crate::interaction::OwnerActionPurpose::AlertsRepair,
            )
            .await
        }
        "private_projection" => {
            super::private_projection::tool(
                app,
                key,
                human,
                request,
                arguments,
                closed,
                crate::interaction::OwnerActionPurpose::Projection,
            )
            .await
        }
        "heartbeat_source" => {
            let args: HeartbeatSource = serde_json::from_value(arguments)?;
            store.heartbeat_source(
                human,
                key,
                &request.native_session,
                &args.return_id,
                &args.source,
                &args.revision,
                args.offset,
            )
        }
        "attention_source" => {
            let args: AttentionSource = serde_json::from_value(arguments)?;
            store.native_routed_source(
                human,
                key,
                &request.native_session,
                &args.return_id,
                &args.revision,
                args.offset,
            )
        }
        "matrix_reported" => {
            let args: MatrixReported = serde_json::from_value(arguments)?;
            store.interaction_matrix_reported(
                human,
                key,
                &request.native_session,
                &args.message_id,
                &args.revision,
            )?;
            Ok(
                json!({"incorporation_reported":true,"hearing_receipt":false,"task_completed":false,"peer_reply_sent":false}),
            )
        }
        "attention_reported" => {
            let args: AttentionReported = serde_json::from_value(arguments)?;
            store.native_routed_reported(
                human,
                key,
                &request.native_session,
                &args.return_id,
                &args.revision,
            )?;
            Ok(json!({"incorporated":true,"hearing_receipt":false,"task_completed":false}))
        }
        "workflow_question" => {
            let args: Question = serde_json::from_value(arguments)?;
            store.interaction_workflow_question(
                human,
                key,
                &request.native_session,
                &args.question,
                &args.revision,
                args.offset,
            )
        }
        "workflow_supersede" => {
            let args: Supersede = serde_json::from_value(arguments)?;
            store.interaction_workflow_supersede(
                human,
                key,
                &request.native_session,
                &format!("telegram:{}", app.shared.bot_id),
                &args.workflow,
                &args.revision,
                args.input_ref,
            )
        }
        "workflow_status" => {
            let args: Selection = serde_json::from_value(arguments)?;
            store.interaction_workflow_status(human, key, &request.native_session, &args.workflow)
        }
        "workflow_attention" if arguments == json!({}) => view(app, human, key),
        "workflow_advance" => {
            let args: Advance = serde_json::from_value(arguments)?;
            let instruction = store.interaction_workflow_advance_at_turn(
                human,
                key,
                &request.native_session,
                Some(&request.native_turn),
                &args.workflow,
                &args.revision,
                closed,
            )?;
            let mut outcome = None;
            if let Some(i) = instruction {
                let error = super::routing::dispatch(app, &i.id, human)
                    .await
                    .err()
                    .map(|_| "Dispatch unconfirmed; inspect retained instruction without replay");
                outcome = Some(
                    json!({"instruction":store.interaction_instruction(&i.id,human)?,"dispatch_error":error}),
                );
            }
            Ok(
                json!({"workflow":store.interaction_workflow_status(human,key,&request.native_session,&args.workflow)?,"new_admission":outcome,"automatic_native_return":super::routing::profile(&app.shared)?.native_workflow_returns,"meaning":"Configured native return policy; retained workflow progression only. Native acceptance, result coverage, integration and human publication remain separate."}),
            )
        }
        "workflow_reported" => {
            let args: Advance = serde_json::from_value(arguments)?;
            store.interaction_workflow_reported(
                human,
                key,
                &request.native_session,
                &args.workflow,
                &args.revision,
            )?;
            Ok(
                json!({"acknowledged_offer":args.revision,"hearing_receipt":false,"workflow_completed":false}),
            )
        }
        "workflow_finish" => {
            let args: Finish = serde_json::from_value(arguments)?;
            store.interaction_workflow_finish(
                human,
                key,
                &request.native_session,
                &args.workflow,
                &args.revision,
                &args.checkpoint,
            )
        }
        _ => bail!("Unsupported workflow operation"),
    }
}

/// Continue retained known-unsent returns through the existing finite journal.
/// No new callback sources, model polling, timer or parallel execution queue.
pub(super) async fn recover_unsent(app: &App) -> Result<()> {
    let Some(cfg) = app.shared.config.interaction.as_ref() else {
        return Ok(());
    };
    if app.shared.shutdown.is_cancelled() {
        return Ok(());
    }
    // Foreground voice owns its existing known-unsent returns independently
    // of routed/workflow attention. Their flags still select only their own
    // journals below; this neither discovers new sources nor retries unknowns.
    for selected in app.shared.store.native_returns_recover_unsent(
        cfg.human_id,
        cfg.entry(),
        cfg.native_workflow_returns,
        cfg.native_routed_returns,
    )? {
        let id = selected.id.clone();
        let attempt = selected.attempts;
        if deliver(app, selected).await.is_err() {
            app.shared.store.workflow_native_outcome_attempt(
                &id,
                attempt,
                "retained_unsent",
                None,
            )?;
        }
    }
    Ok(())
}
fn deliver_retained(
    app: &App,
    selected: crate::store::ReturnDispatch,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + '_>> {
    Box::pin(async move {
        let id = selected.id.clone();
        let attempt = selected.attempts;
        if deliver(app, selected).await.is_err() {
            app.shared.store.workflow_native_outcome_attempt(
                &id,
                attempt,
                "retained_unsent",
                None,
            )?;
        }
        Ok(())
    })
}
/// The selected server-owned Live producer coalesces complete semantic sources.
/// It reuses native internal admission; no synthetic workflow or human input.
pub(super) async fn foreground(app: &App, human: i64, dialogue: &str) -> Result<()> {
    let cfg = super::routing::profile(&app.shared)?;
    if cfg.human_id != human {
        bail!("Live context owner mismatch");
    }
    if let Some(selected) =
        app.shared
            .store
            .native_foreground_reserve(human, cfg.entry(), dialogue)?
    {
        let owned = app.clone();
        tokio::spawn(async move {
            let _ = deliver_retained(&owned, selected).await;
        });
    }
    Ok(())
}
pub(super) async fn deliver(app: &App, selected: crate::store::ReturnDispatch) -> Result<()> {
    deliver_fenced(app, selected, None).await
}

/// [`deliver`], for a heartbeat return selected by a pass that began at
/// `pass` (#1823 review): it is admitted only under that pass's migration
/// hold generation.
pub(super) async fn deliver_fenced(
    app: &App,
    selected: crate::store::ReturnDispatch,
    pass: Option<super::heartbeat::fence::Pass>,
) -> Result<()> {
    let id = selected.id.clone();
    let attempt = selected.attempts;
    let result = deliver_fenced_inner(app, selected, pass).await;
    if let Err(error) = &result {
        tracing::warn!(
            return_id = %id,
            attempt,
            reason = %error,
            "Native return delivery failed before submission"
        );
    }
    result
}

async fn deliver_fenced_inner(
    app: &App,
    selected: crate::store::ReturnDispatch,
    pass: Option<super::heartbeat::fence::Pass>,
) -> Result<()> {
    use super::heartbeat::fence;
    // Core M4: Matrix, mailbox and heartbeat returns go to the journal. A
    // journaled return stays retained here (its delivery attempt fails as
    // retained_unsent and recovery retries it).
    let dedup = format!("return:{}:{}", selected.name, selected.id);
    if selected.attention_generation.is_some() {
        // A heartbeat return is admitted only under its pass's fence (#1823,
        // single writer): fenced, it stays retained here, and its recovery
        // is fenced too.
        let flag = &app.shared.engine_flag;
        let pass = match pass {
            Some(pass) => pass,
            None => fence::begin(flag, &app.shared.store, selected.human, selected.entry)?,
        };
        let admitted = fence::admit(flag, &app.shared.store, pass)?;
        // #1785: the batch is journaled for the entry, self-contained, once.
        anyhow::ensure!(
            admitted.is_some(),
            "Nobody serves this conversation; its heartbeat batch stays retained"
        );
        anyhow::ensure!(
            selected.name == "heartbeat_attention",
            "Only a heartbeat batch is journaled for the new core"
        );
        let journaled = super::new_core::journal_heartbeat(app, selected).await;
        drop(admitted);
        return journaled;
    }
    app.shared.engine_flag.admit(
        selected.entry,
        crate::engine_flag::EntryPoint::Mailbox,
        crate::engine_flag::IngressKind::Return,
        &dedup,
        || serde_json::json!({ "return": selected.name, "id": selected.id, "text": selected.output, "dedup": dedup }),
    )?;
    // The context of a voice dialogue is whole in the item, and its
    // incorporation says it was taken in (`new_core_controller`): nothing
    // of it is left to send from here.
    if selected.name == "foreground_context" && super::new_core::owned_by_new(app, selected.entry) {
        return app.shared.store.workflow_native_outcome_attempt(
            &selected.id,
            selected.attempts,
            "accepted",
            Some("flag-journal"),
        );
    }
    anyhow::bail!("Return journaled for the conversation's entry");
}
