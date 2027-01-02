use super::*;
use serde_json::json;
use uuid::Uuid;

/// [`owner_read`] off the async threads: it waits for the store and reads it.
pub(super) async fn owner_view(app: &App, human: i64, args: &str) -> Result<serde_json::Value> {
    let (of, args) = (app.clone(), args.to_owned());
    tokio::task::spawn_blocking(move || owner_read(&of, human, &args)).await?
}

/// Read-only receiver presentation; no native/model/Telegram operation.
fn owner_read(app: &App, human: i64, args: &str) -> Result<serde_json::Value> {
    let cfg = app
        .shared
        .config
        .interaction
        .as_ref()
        .context("Interaction is not configured")?;
    if cfg.human_id != human {
        bail!("Interaction presentation owner mismatch");
    }
    let fields: Vec<_> = args.split_whitespace().collect();
    if let ["artifacts", rest @ ..] = fields.as_slice() {
        let mut result = match rest {
            ["list"] => app.shared.store.artifact_list(human, cfg.entry())?,
            ["detail", id] => {
                let mut value =
                    serde_json::to_value(app.shared.store.artifact_get(human, cfg.entry(), id)?)?;
                value["schema"] = json!("telecodex.artifact/v1");
                value
            }
            _ => bail!("Expected artifacts list or detail ID"),
        };
        result["entry_binding"] = app
            .shared
            .store
            .artifact_entry_binding(human, cfg.entry())?;
        return Ok(result);
    }
    let mut result = match fields.as_slice() {
        ["goals", "list", before] => {
            app.shared
                .store
                .goal_control_views(human, cfg.entry(), before.parse()?)
        }
        ["goals", "detail", id] if Uuid::parse_str(id).is_ok() => {
            app.shared.store.goal_control_view(human, cfg.entry(), id)
        }
        [
            operation,
            delivery,
            native,
            matrix,
            inbox,
            responses,
            publications,
        ] if matches!(*operation, "list" | "before") => {
            app.shared.store.interaction_presentation_page_publications(
                human,
                cfg.entry(),
                delivery.parse()?,
                native.parse()?,
                Some(matrix.parse()?),
                Some(inbox.parse()?),
                Some(responses.parse()?),
                Some(publications.parse()?),
                *operation == "before",
            )
        }
        [operation, delivery, native, matrix, inbox, responses]
            if matches!(*operation, "list" | "before") =>
        {
            app.shared.store.interaction_presentation_page_messages(
                human,
                cfg.entry(),
                delivery.parse()?,
                native.parse()?,
                Some(matrix.parse()?),
                Some(inbox.parse()?),
                Some(responses.parse()?),
                *operation == "before",
            )
        }
        [operation, delivery, native, matrix] if matches!(*operation, "list" | "before") => {
            app.shared.store.interaction_presentation_page_matrix(
                human,
                cfg.entry(),
                delivery.parse()?,
                native.parse()?,
                Some(matrix.parse()?),
                *operation == "before",
            )
        }
        ["list", delivery, native] => app.shared.store.interaction_presentation_list(
            human,
            cfg.entry(),
            delivery.parse()?,
            native.parse()?,
        ),
        ["before", delivery, native] => app.shared.store.interaction_presentation_page(
            human,
            cfg.entry(),
            delivery.parse()?,
            native.parse()?,
            true,
        ),
        ["speech", id, revision, offset] if id.len() <= 448 && revision.len() == 64 => app
            .shared
            .store
            .interaction_live_speech_part(human, cfg.entry(), id, revision, offset.parse()?),
        ["part", id, revision, offset] if id.len() <= 64 && revision.len() == 64 => app
            .shared
            .store
            .interaction_presentation_part(human, cfg.entry(), id, revision, offset.parse()?),
        _ => bail!(
            "Expected presentation list|before DELIVERY_CURSOR NATIVE_CURSOR or part SOURCE REVISION OFFSET"
        ),
    }?;
    if result["schema"] == "telecodex.presentation-list/v1" {
        result["can_select_claude"] = json!(
            cfg.claude_foreground
                .as_ref()
                .is_some_and(|foreground| foreground.interaction_origin.is_some()
                    || foreground.interaction_direct)
        );
        result["claude_requires_paired_actor"] = json!(
            cfg.claude_foreground
                .as_ref()
                .is_some_and(|foreground| foreground.interaction_direct)
        );
        let targets = cfg
            .targets
            .iter()
            .map(|target| {
                (
                    SessionKey::new(cfg.chat_id, Some(target.topic_id)),
                    target.name.clone(),
                )
            })
            .collect::<Vec<_>>();
        result["expression_pack_sha256"] = serde_json::to_value(
            cfg.expression_pack
                .as_ref()
                .map(|p| p.fingerprint())
                .transpose()?,
        )?;
        result["expression_pack"] = serde_json::to_value(&cfg.expression_pack)?;
        result["activity"] = app
            .shared
            .store
            .interaction_activity(human, cfg.entry(), &targets)?;
        result["workflow_attention"] = super::workflows::view(app, human, cfg.entry())?;
        result["goal_controls"] = app.shared.store.goal_control_views(human, cfg.entry(), 0)?;
        result["goal_failure_evidence"] = serde_json::Value::Array(
            std::iter::once(cfg.entry()).chain(targets.iter().map(|(key,_)|*key)).map(|target| {
                match app.shared.store.goal_recovery_summary(human,target) {
                    Ok(evidence)=>json!({"target":target,"availability":"observed","evidence":evidence}),
                    Err(_)=>json!({"target":target,"availability":"unknown","execution_enabled":false}),
                }
            }).collect()
        );
    }
    if result["schema"]
        .as_str()
        .is_some_and(|s| s.starts_with("telecodex.goal-control-"))
    {
        return Ok(result);
    }
    if let Some(items) = result["items"].as_array_mut() {
        for item in items {
            source_label(&app.shared, item)?;
        }
    } else {
        source_label(&app.shared, &mut result)?;
    }
    Ok(result)
}

fn source_label(shared: &AppShared, source: &mut serde_json::Value) -> Result<()> {
    if matches!(
        source["kind"].as_str(),
        Some("matrix_inbox" | "matrix_response")
    ) {
        let cfg = super::routing::profile(shared)?;
        let author = source["source_author"].clone();
        let own = cfg
            .matrix_transport
            .as_ref()
            .map(|t| serde_json::to_value(&t.source))
            .transpose()?
            .is_some_and(|v| {
                v["being_ref"] == author["being_ref"]
                    && v["embodiment_id"] == author["embodiment_id"]
            });
        let own = own || source["kind"] == "matrix_response";
        source["direction"] = json!(if own { "outgoing" } else { "incoming" });
        // Labels come from a verified membership answer, possibly from before
        // a later removal (presentation only); otherwise the signed being
        // reference itself, never a configured name.
        let being = author["being_ref"].as_str();
        let name = cfg
            .matrix_transport
            .as_ref()
            .zip(being)
            .and_then(|(transport, being)| super::matrix::historical_name(transport, being))
            .unwrap_or_else(|| being.unwrap_or("Unknown sender").to_owned());
        source["label"] = json!(format!(
            "Matrix · {} · {name}",
            if own { "outgoing" } else { "incoming" }
        ));
        return Ok(());
    }
    if source["kind"] == "matrix_result" {
        return Ok(());
    }
    source["label"] = if matches!(
        source["kind"].as_str(),
        Some("worker_result" | "worker_progress")
    ) {
        let target: SessionKey = serde_json::from_value(source["target"].clone())?;
        serde_json::json!(format!("#{}", super::routing::label(shared, target)))
    } else {
        serde_json::json!("Integrator")
    };
    Ok(())
}
