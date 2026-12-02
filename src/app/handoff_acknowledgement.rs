use super::*;
use crate::interaction::Instruction;
use serde_json::json;
use std::time::Duration;

pub(super) fn codex_selected(shared: &AppShared, input: &Instruction) -> Result<bool> {
    Ok(input
        .target_execution
        .as_ref()
        .is_some_and(|binding| binding.harness == crate::execution::Harness::Codex)
        && shared
            .config
            .interaction
            .as_ref()
            .is_some_and(|config| config.requires_handoff_acknowledgement(input.target))
        && shared
            .store
            .interaction_author(&input.id, input.human_id)?
            .as_ref()
            .is_some_and(super::routing::handoff_acknowledgement_author))
}

pub(super) fn acknowledgement_prompt(packet: &str) -> String {
    format!(
        "[Gateway: handoff acknowledgement]\n\
         Reply briefly with what you understood, how you plan to proceed, and any material concern. \
         You may read relevant context. Do not make changes or start the work in this turn. \
         Gateway will admit the original handoff after publishing this reply. Read the handoff below as context for this \
         acknowledgement. Its execution and result instructions apply to the work turn. Return ordinary prose here.\n\n{packet}"
    )
}

pub(super) fn work_prompt(packet: &str) -> String {
    format!(
        "[Gateway: handoff work]\n\
         Proceed with the original request below. Resolve ordinary uncertainties from the available context, \
         and consult the requesting session or the relevant collaborator through existing authorized channels when needed. \
         Keep working on independent parts within scope. If an essential prerequisite remains missing, \
         explain precisely what is blocked and what is needed. Do not assume the paired human is available.\n\n{packet}"
    )
}

pub(super) async fn run_codex(
    app: &App,
    request: &TurnRequest,
    input: &Instruction,
    cancel_slot: Arc<StdMutex<Option<CancellationToken>>>,
) -> Result<()> {
    let shared = &app.shared;
    let store = &shared.store;
    let session = store
        .get_session(input.target)?
        .filter(|session| session.id == input.target_session)
        .context("Codex acknowledgement topic changed")?;
    let author = store
        .interaction_author(&input.id, input.human_id)?
        .context("Codex acknowledgement author disappeared")?;
    let Some((local, _)) = store.begin_routed_portable_mode(input, request, true)? else {
        return Ok(());
    };
    let cancel = shared.shutdown.child_token();
    *cancel_slot.lock().expect("cancel mutex poisoned") = Some(cancel.clone());
    let mut preliminary = request.clone();
    preliminary.prompt = acknowledgement_prompt(&request.prompt);
    preliminary.attachments.clear();
    let receipt_id = uuid::Uuid::new_v5(
        &uuid::Uuid::NAMESPACE_OID,
        format!("handoff-acknowledgement:{}", input.id).as_bytes(),
    );
    let runner = shared
        .codex
        .with_client_message_id(Some(receipt_id.to_string()))
        .with_single_native_turn();
    let (steer, receiver) = mpsc::unbounded_channel();
    drop(steer);
    let bound = Arc::new(StdMutex::new(None::<String>));
    let event_bound = bound.clone();
    let terminal = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let event_terminal = terminal.clone();
    let result = tokio::time::timeout(
        Duration::from_secs(150),
        runner.run_turn(&session, &preliminary, cancel.clone(), receiver, |event| {
            let bound = event_bound.clone();
            let terminal = event_terminal.clone();
            async move {
                match event {
                    CodexEvent::ThreadStarted(native) => {
                        store.record_turn_native_thread(local, &native)?;
                        store.bind_codex_turn(local, &native)?;
                        *bound
                            .lock()
                            .expect("acknowledgement binding mutex poisoned") = Some(native);
                    }
                    CodexEvent::NativeTurnReleasing => {
                        let native = bound
                            .lock()
                            .expect("acknowledgement binding mutex poisoned")
                            .clone()
                            .context("Codex acknowledgement native binding unavailable")?;
                        store.expose_codex_handoff_acknowledgement(input, local, &native)?;
                    }
                    CodexEvent::NativeTurnTerminal { status, .. } => {
                        terminal.store(status == "completed", std::sync::atomic::Ordering::Relaxed);
                    }
                    _ => {}
                }
                Ok(CodexEventOutcome::None)
            }
        }),
    )
    .await;
    let outcome = match result {
        Ok(Ok(summary)) if terminal.load(std::sync::atomic::Ordering::Relaxed) => summary.codex_thread_id.as_deref()
            .and_then(|native| completed_acknowledgement(native, &summary.assistant_text)),
        Ok(Ok(_)) => None,
        Ok(Err(error)) => {
            tracing::warn!(%error, local, "Codex handoff acknowledgement ended without a confirmed response");
            None
        }
        Err(_) => {
            cancel.cancel();
            tracing::warn!(local, "Codex handoff acknowledgement collection deadline expired");
            None
        }
    }.unwrap_or_else(|| json!({"phase":"uncertain"}));
    let wait_for_telegram = shared.config.telegram.enabled
        && author["human_parent"]["channel"]
            .as_str()
            .is_some_and(|c| c.starts_with("telegram:"));
    store.finish_routed_handoff_acknowledgement(input, local, &outcome, wait_for_telegram)?;
    super::topic_publications::recover_handoffs(shared.clone())
}

pub(super) fn completed_acknowledgement(native: &str, text: &str) -> Option<serde_json::Value> {
    let text = crate::interaction::visible_answer(text).trim();
    if text.is_empty() {
        return None;
    }
    let mut end = text.len().min(4000);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Some(json!({"phase":"completed", "sessionId": native, "text": &text[..end]}))
}
