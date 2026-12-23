//! Native worker protocol shared by the Gateway's foreground entrypoints.
mod general_delivery;
#[cfg(target_os = "linux")]
mod resident;
pub(in crate::app) use general_delivery::{
    GeneralSource, attributed_packet, general_topic, quota_packet, run_general_delivery,
    tribu_packet,
};

use super::AppShared;
#[cfg(target_os = "linux")]
use crate::store::ResidentControllerClaim;
use crate::store::{ClaudeContinuation, valid_claude_scope};
use crate::{
    execution::{Harness, ToolInvocation},
    interaction::ForegroundEngine,
};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) struct AcpTopicTurn<'a> {
    workspace: &'a str,
    native_session_id: Option<&'a str>,
    store_id: Option<&'a str>,
    /// Muse: the owner's context threshold and the seed for a fresh session.
    lean_resume: Option<&'a Value>,
    /// agy and Muse: the topic, so the worker can register its scoped Home
    /// publisher (the grant file is named after it).
    topic_id: Option<i64>,
}

pub(in crate::app) struct WorkerTurn<'a, 's> {
    pub id: &'a str,
    pub session: &'a str,
    pub resume: &'a [ClaudeContinuation],
    pub(super) acp_topic: Option<AcpTopicTurn<'a>>,
    pub bounded_acp_resume: Option<&'a str>,
    pub human_original: bool,
    pub native_goal_command: bool,
    pub native_goal_rearm: Option<&'a Value>,
    pub routed_human: bool,
    pub routed_host_access: bool,
    pub session_instructions: Option<&'a str>,
    pub standing_identity: Option<&'a crate::identity_prompt::StandingIdentity>,
    pub workspace: Option<&'a std::path::Path>,
    pub topic_id: Option<i64>,
    /// Owner-selected `{model?, effort?}` for a worker declaring per-turn selection.
    pub selection: Option<&'a Value>,
    pub selected_profile: Option<&'a crate::interaction::EmptyTopicProfile>,
    pub output_directory: Option<&'a std::path::Path>,
    pub history_seed: Option<&'a Value>,
    /// A pending migration continuity block, attached before the original.
    pub continuity_seed: Option<&'a Value>,
    /// The seed is the history an R3 import prepared (its stored origin).
    pub continuity_history: bool,
    pub interruption: Option<&'a Value>,
    pub project_checkpoint: Option<&'a str>,
    pub project_checkpoint_required: bool,
    /// A committed workspace migration the Claude worker must apply first.
    pub relocation: Option<&'a crate::store::WorkspaceRelocation>,
    pub text: &'a str,
    pub attachments: &'a [crate::models::LocalAttachment],
    pub body: Value,
    pub cancel: &'a tokio_util::sync::CancellationToken,
    pub shutdown: &'a tokio_util::sync::CancellationToken,
    pub controller: Option<WorkerController<'a>>,
    pub steering: Option<&'a mut WorkerSteering<'s>>,
    pub acceptance: Option<WorkerAcceptance<'a>>,
    pub(super) progress: Option<WorkerProgress>,
    pub(super) resident: Option<&'a crate::interaction::ResidentWorkerConfig>,
}

pub(in crate::app) struct WorkerAcceptance<'a> {
    shared: &'a Arc<AppShared>,
    input: AcceptanceInput<'a>,
    local_turn: i64,
    require_work: bool,
}

/// The input whose native receipt a turn records.
pub(in crate::app) enum AcceptanceInput<'a> {
    /// A routed instruction (`interaction_instructions`).
    Routed(&'a crate::interaction::Instruction),
    /// The paired human's original of a Claude-served general
    /// (`conversation_inputs`).
    General(&'a crate::store::ConversationInput),
}

pub(in crate::app) struct WorkerSteering<'a> {
    app: &'a super::App,
    root: SteerRoot<'a>,
    workspace: &'a std::path::Path,
    active: super::ActiveTurnSteerHandle,
    receiver: tokio::sync::mpsc::UnboundedReceiver<crate::codex::CodexSteerRequest>,
    /// Submitted steers by wire ID. A general steer is answered at its native
    /// receipt, so its response is taken there.
    sent: Vec<(
        String,
        Option<tokio::sync::oneshot::Sender<crate::codex::CodexSteerResponse>>,
    )>,
    /// Wire IDs of the paired human's originals in a general turn.
    human_ids: Vec<String>,
}

/// The input whose turn a steer enters.
pub(in crate::app) enum SteerRoot<'a> {
    /// A routed instruction; its journal is `interaction_instructions`.
    Routed(&'a crate::interaction::Instruction),
    /// A turn of the Claude-served general conversation (a human original or
    /// an attributed delivery). Steers are the paired human's portable
    /// originals and attributed returns, journaled in `conversation_inputs`
    /// and `general_deliveries`.
    General(GeneralSteerRoot),
}

pub(in crate::app) struct GeneralSteerRoot {
    key: crate::models::SessionKey,
    human: i64,
    session: i64,
}

/// Wire prefixes of the general's steer requests; the rest is the UUID the
/// worker receives.
pub(in crate::app) const GENERAL_HUMAN_STEER: &str = "conversation:";
pub(in crate::app) const GENERAL_RETURN_STEER: &str = "general-delivery:";

const MAX_WORKER_STEERS: usize = 32;

/// Labels the console steer decider may report. A decision is diagnostics:
/// it goes to the Gateway log only, never to a reply, draft or user surface.
const STEER_TOOL_REASONS: &[&str] = &[
    "wait",
    "observation",
    "read",
    "in_process_tool",
    "may_have_effects",
    "background_launch",
    "unclassified",
    "substitution",
    "writes_file",
    "parallel_tools",
    "ambiguous_process",
    "process_not_found",
    "shared_process_group",
];

/// (tool use, tool, decision, reason) of one well-formed decider report.
fn steer_tool_decision(frame: &Value) -> Option<(&str, &str, &str, &str)> {
    fn label<'a>(frame: &'a Value, name: &str) -> Option<&'a str> {
        frame[name]
            .as_str()
            .filter(|value| !value.is_empty() && value.len() <= 128)
            .filter(|value| value.bytes().all(|byte| byte.is_ascii_graphic()))
    }
    let decision = (
        label(frame, "toolUseId")?,
        label(frame, "tool")?,
        label(frame, "decision")?,
        label(frame, "reason")?,
    );
    let cut = matches!(decision.3, "wait" | "observation" | "read");
    (frame.as_object().is_some_and(|object| object.len() == 8)
        && STEER_TOOL_REASONS.contains(&decision.3)
        && match decision.2 {
            "cancelled" => cut,
            "deferred" => !cut,
            _ => false,
        })
    .then_some(decision)
}

fn log_steer_tool_decision(frame: &Value) {
    match steer_tool_decision(frame) {
        Some((tool_use, tool, decision, reason)) => tracing::info!(
            target: "daimon_gateway::steer_decider",
            tool_use,
            tool,
            decision,
            reason,
            "Native steer tool decision"
        ),
        None => tracing::warn!(
            target: "daimon_gateway::steer_decider",
            "Ignored a malformed native steer tool decision"
        ),
    }
}

/// (steer ID, reason label) of a well-formed console stop order.
fn steer_stop(frame: &Value) -> Option<(&str, &str)> {
    let id = frame["id"].as_str()?;
    let reason = frame["reason"].as_str()?;
    (frame.as_object().is_some_and(|object| object.len() == 6)
        && super::steer_modes::STOP_REASONS.contains(&reason))
    .then_some((id, reason))
}

fn log_stop_order(reason: &str) {
    tracing::info!(
        target: "daimon_gateway::steer_decider",
        outcome = "interrupt",
        reason,
        "Paired stop order interrupts the running turn"
    );
}

#[cfg(test)]
#[test]
fn every_running_turn_of_a_steerable_harness_takes_the_humans_originals() {
    // Whoever started the turn (an encargo, a return, a goal round), a
    // harness with a safe native boundary negotiates steering for it.
    for engine in [
        ForegroundEngine::Claude,
        ForegroundEngine::Muse,
        ForegroundEngine::Qwen,
        ForegroundEngine::MiniMax,
    ] {
        assert!(human_steerable_engine(engine));
    }
    // No safe injection point: the original queues with a visible status.
    assert!(!human_steerable_engine(ForegroundEngine::Antigravity));
    assert!(!human_steerable_engine(ForegroundEngine::Goose));
}

#[cfg(test)]
#[test]
fn steer_stops_carry_only_an_id_and_a_known_label() {
    let frame = |reason: &str| json!({"schema":"s","inputId":"i","sessionId":"x","type":"steer_stop","id":"c","reason":reason});
    assert_eq!(
        steer_stop(&frame("stop_phrase")),
        Some(("c", "stop_phrase"))
    );
    assert_eq!(
        steer_stop(&frame("repeated_token")),
        Some(("c", "repeated_token"))
    );
    assert!(steer_stop(&frame("pará")).is_none());
    let mut text = frame("stop_phrase");
    text["text"] = json!("pará");
    assert!(steer_stop(&text).is_none());
}

#[cfg(test)]
#[test]
fn steer_tool_decisions_are_bounded_diagnostic_labels() {
    let frame = |decision: &str, reason: &str| {
        json!({"schema":"s","inputId":"i","sessionId":"x","type":"steer_tool_decision",
            "toolUseId":"toolu_1","tool":"Bash","decision":decision,"reason":reason})
    };
    assert_eq!(
        steer_tool_decision(&frame("cancelled", "wait")),
        Some(("toolu_1", "Bash", "cancelled", "wait"))
    );
    assert!(steer_tool_decision(&frame("deferred", "writes_file")).is_some());
    assert!(steer_tool_decision(&frame("deferred", "parallel_tools")).is_some());
    // A write, an effectful command or an unknown label is never reported as cut.
    assert!(steer_tool_decision(&frame("cancelled", "writes_file")).is_none());
    assert!(steer_tool_decision(&frame("cancelled", "may_have_effects")).is_none());
    assert!(steer_tool_decision(&frame("deferred", "wait")).is_none());
    assert!(steer_tool_decision(&frame("interrupted", "wait")).is_none());
    assert!(steer_tool_decision(&frame("deferred", "sleep 600 && git push")).is_none());
    let mut extra = frame("cancelled", "wait");
    extra["command"] = json!("sleep 600");
    assert!(steer_tool_decision(&extra).is_none());
    let mut long = frame("cancelled", "wait");
    long["tool"] = json!("x".repeat(129));
    assert!(steer_tool_decision(&long).is_none());
}

pub(super) struct WorkerProgress {
    drafts: tokio::sync::watch::Sender<String>,
    task: tokio::task::JoinHandle<()>,
    text: String,
    /// Durable messages for completed iterations of a native goal.
    checkpoints: Option<tokio::sync::mpsc::UnboundedSender<(u64, String)>>,
    checkpoint_task: Option<tokio::task::JoinHandle<()>>,
}

const MAX_DRAFT_CHARS: usize = 640;
const MAX_GOAL_CHECKPOINTS: usize = 64;
const MAX_GOAL_CHECKPOINT_CHARS: usize = 3000;

impl WorkerProgress {
    fn telegram(shared: &Arc<AppShared>, key: crate::models::SessionKey, local_turn: i64) -> Self {
        let (drafts, mut updates) = tokio::sync::watch::channel(String::new());
        let telegram = super::presentation::turn_telegram(shared, Some(local_turn));
        let debounce = std::time::Duration::from_millis(shared.config.edit_debounce_ms)
            .max(crate::telegram::outbound_interval_for_chat(key.chat_id));
        let (checkpoints, mut pending) = tokio::sync::mpsc::unbounded_channel::<(u64, String)>();
        let checkpoint_telegram = telegram.clone();
        let checkpoint_task = tokio::spawn(async move {
            let thread = Some(key.thread_id).filter(|thread| *thread != 0);
            let mut sent = 0;
            while let Some((iteration, text)) = pending.recv().await {
                if sent == MAX_GOAL_CHECKPOINTS {
                    break;
                }
                sent += 1;
                let body = format!(
                    "<i>Goal · iteration {iteration}</i>\n\n{}",
                    crate::render::render_markdown_to_html(&text)
                );
                // A checkpoint is progress. Its failure never replaces or
                // delays the canonical final reply.
                if let Err(error) = checkpoint_telegram
                    .send_message(crate::telegram::SendMessage::html(
                        key.chat_id,
                        thread,
                        body,
                    ))
                    .await
                {
                    tracing::warn!(local_turn, %error, "Telegram did not accept the goal checkpoint");
                }
            }
        });
        let task = tokio::spawn(async move {
            let mut delivered = false;
            while updates.changed().await.is_ok() {
                let text = updates.borrow_and_update().clone();
                // A streamed footer may not yet be valid JSON. Withhold it
                // from the first complete opening label and carry partial labels.
                const FOOTER: &str = "<daimon-result>";
                let text = text.split(FOOTER).next().unwrap_or_default();
                let text = (1..FOOTER.len())
                    .rev()
                    .find_map(|length| text.strip_suffix(&FOOTER[..length]))
                    .unwrap_or(text);
                if text.trim().is_empty() {
                    continue;
                }
                let result = telegram
                    .send_message_draft(crate::telegram::SendMessageDraft::html(
                        key.chat_id,
                        Some(key.thread_id).filter(|thread| *thread != 0),
                        local_turn,
                        html_escape::encode_safe(text).into_owned(),
                    ))
                    .await;
                match result {
                    Ok(true) => {}
                    // Another topic of the chat holds or awaits the preview
                    // (`OutboundRateLimiter::admit_draft`): this turn shows none.
                    Ok(false) => {
                        tracing::info!(local_turn, "Claude draft yielded to another topic");
                        break;
                    }
                    // A rejected or unconfirmed preview must never delay or
                    // replace the canonical native reply.
                    Err(_) => {
                        tracing::warn!(local_turn, "Telegram did not confirm the Claude draft");
                        break;
                    }
                }
                if !delivered {
                    tracing::info!(local_turn, "Telegram accepted the Claude draft");
                    delivered = true;
                }
                tokio::time::sleep(debounce).await;
            }
        });
        Self {
            drafts,
            task,
            text: String::new(),
            checkpoints: Some(checkpoints),
            checkpoint_task: Some(checkpoint_task),
        }
    }

    fn working(&self) {
        if self.text.is_empty() && self.drafts.borrow().is_empty() {
            self.drafts.send_replace("Working…".to_owned());
        }
    }

    fn receive(&mut self, progress: &Value, publish: bool) {
        if progress["kind"] == "checkpoint" {
            if let (Some(iteration), Some(text), Some(checkpoints)) = (
                progress["iteration"].as_u64(),
                progress["text"].as_str(),
                self.checkpoints.as_ref(),
            ) {
                let text: String = text.chars().take(MAX_GOAL_CHECKPOINT_CHARS).collect();
                if publish && !text.trim().is_empty() {
                    // The next iteration starts a fresh live preview.
                    self.text.clear();
                    let _ = checkpoints.send((iteration, text));
                }
            }
            return;
        }
        if matches!(progress["kind"].as_str(), Some("tool" | "subagent")) {
            if publish {
                self.working();
            }
            return;
        }
        if progress["kind"] != "draft" {
            return;
        }
        if let Some(delta) = progress["text"].as_str().filter(|text| text.len() <= 2048) {
            // Bound the escaped Telegram payload and keep only one latest
            // snapshot for a slow transport. A long reply rolls: the preview
            // shows its latest text instead of freezing at the first bytes.
            self.text.push_str(delta);
            let count = self.text.chars().count();
            if count > MAX_DRAFT_CHARS {
                let tail: String = self
                    .text
                    .chars()
                    .skip(count - (MAX_DRAFT_CHARS - 1))
                    .collect();
                self.text = format!("…{tail}");
            }
            if publish {
                self.publish_text();
            }
        }
    }

    fn publish_text(&self) {
        if !self.text.is_empty() {
            self.drafts.send_if_modified(|published| {
                if published == &self.text {
                    return false;
                }
                published.clone_from(&self.text);
                true
            });
        }
    }
}

impl Drop for WorkerProgress {
    fn drop(&mut self) {
        self.task.abort();
        // Let queued checkpoints finish; closing the channel ends the task.
        self.checkpoints.take();
        self.checkpoint_task.take();
    }
}

#[cfg(test)]
#[tokio::test]
async fn claude_long_draft_rolls_to_its_latest_text() {
    let (drafts, mut updates) = tokio::sync::watch::channel(String::new());
    let mut progress = WorkerProgress {
        drafts,
        task: tokio::spawn(std::future::pending()),
        text: String::new(),
        checkpoints: None,
        checkpoint_task: None,
    };
    progress.receive(&json!({"kind":"draft","text":"a".repeat(600)}), true);
    progress.receive(&json!({"kind":"draft","text":"b".repeat(100)}), true);
    let shown = updates.borrow_and_update().clone();
    assert_eq!(shown.chars().count(), MAX_DRAFT_CHARS);
    assert!(shown.starts_with('…'));
    assert!(shown.ends_with(&"b".repeat(100)));
}

#[cfg(test)]
#[tokio::test]
async fn claude_goal_checkpoints_are_bounded_and_only_sent_when_published() {
    let (drafts, _updates) = tokio::sync::watch::channel(String::new());
    let (checkpoints, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let mut progress = WorkerProgress {
        drafts,
        task: tokio::spawn(std::future::pending()),
        text: "Live preview".to_owned(),
        checkpoints: Some(checkpoints),
        checkpoint_task: None,
    };
    progress.receive(
        &json!({"kind":"checkpoint","iteration":1,"text":"Replayed"}),
        false,
    );
    progress.receive(
        &json!({"kind":"checkpoint","iteration":2,"text":"  "}),
        true,
    );
    progress.receive(&json!({"kind":"checkpoint","text":"No iteration"}), true);
    assert!(sent.try_recv().is_err());
    assert_eq!(progress.text, "Live preview");
    progress.receive(
        &json!({"kind":"checkpoint","iteration":3,"text":"x".repeat(5000)}),
        true,
    );
    let (iteration, text) = sent.try_recv().unwrap();
    assert_eq!(iteration, 3);
    assert_eq!(text.chars().count(), MAX_GOAL_CHECKPOINT_CHARS);
    assert!(progress.text.is_empty());
}

#[cfg(test)]
#[tokio::test]
async fn claude_progress_reconstructs_one_preview_before_receiving_new_text() {
    let (drafts, mut updates) = tokio::sync::watch::channel(String::new());
    let mut progress = WorkerProgress {
        drafts,
        task: tokio::spawn(std::future::pending()),
        text: String::new(),
        checkpoints: None,
        checkpoint_task: None,
    };
    progress.working();
    assert_eq!(&*updates.borrow_and_update(), "Working…");
    progress.receive(&json!({"kind":"draft","text":"First"}), false);
    progress.receive(&json!({"kind":"draft","text":" sentence."}), false);
    assert!(!updates.has_changed().unwrap());
    progress.publish_text();
    assert_eq!(&*updates.borrow_and_update(), "First sentence.");
    progress.publish_text();
    assert!(!updates.has_changed().unwrap());
    progress.receive(&json!({"kind":"draft","text":" Second."}), true);
    assert_eq!(&*updates.borrow_and_update(), "First sentence. Second.");
}

pub(in crate::app) struct WorkerController<'a> {
    app: &'a super::App,
    key: crate::models::SessionKey,
    human: i64,
    local_turn: i64,
    routed: bool,
}

#[cfg(unix)]
pub(super) struct OwnedProcessGroup(pub(super) u32);
#[cfg(unix)]
impl Drop for OwnedProcessGroup {
    fn drop(&mut self) {
        // Only the process group created for this configured child.
        unsafe {
            libc::kill(-(self.0 as i32), libc::SIGKILL);
        }
    }
}

#[cfg(unix)]
fn attach_claude_context(start: &mut Value, field: &str, context: Value) -> Result<()> {
    // Match the worker-pipes.mjs frame limit, excluding the line terminator.
    const MAX_FRAME_BYTES: usize = 128 * 1024;
    start[field] = context;
    if serde_json::to_vec(start)?.len() > MAX_FRAME_BYTES {
        start
            .as_object_mut()
            .expect("worker start object")
            .remove(field);
    }
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn checkpoint_yields_to_the_original_at_the_worker_frame_bound() {
    let mut start = json!({"text": "x".repeat(128 * 1024 - 100)});
    let original = start.clone();
    attach_claude_context(
        &mut start,
        "projectCheckpoint",
        json!("\u{0001}".repeat(20)),
    )
    .unwrap();
    assert_eq!(start, original);
    attach_claude_context(&mut start, "projectCheckpoint", json!("Verified revision.")).unwrap();
    assert_eq!(start["projectCheckpoint"], "Verified revision.");
}

#[cfg(unix)]
fn controller_frame_matches(frame: &Value, native: &str, call: u64) -> bool {
    frame.as_object().is_some_and(|object| object.len() == 8)
        && frame["nativeSessionId"] == native
        && frame["callId"].as_u64() == Some(call)
        && frame["operation"]
            .as_str()
            .is_some_and(|name| name.len() <= 64)
        && frame["arguments"].is_object()
        && frame["arguments"].to_string().len() <= 15600
}

/// The longest controller reply text a portable worker receives. Claude
/// refuses longer tool output, so a larger reply is withheld whole with a
/// structured paging error, never cut into invalid JSON.
pub(super) const CONTROLLER_REPLY_CHARS: usize = 24_000;

#[cfg(unix)]
fn oversized_reply(operation: &Value, succeeded: bool, characters: usize) -> String {
    let paging = match operation.as_str() {
        Some("candidates") => {
            "inventory: call again with cursor set to next_cursor; inspect or support: select one topic"
        }
        Some("conversation") => {
            "follow the returned cursors; read one source with conversation_part and next_offset"
        }
        Some("session_requests") => "pass request_id to read one request",
        _ => {
            "use the operation's paging (cursor/next_cursor, offset/next_offset or before) or a narrower selection"
        }
    };
    json!({"kind":"controller_reply_too_large","operation":operation,"characters":characters,
        "limit":CONTROLLER_REPLY_CHARS,"operation_succeeded":succeeded,"reply_withheld":true,
        "paging":paging,"retry":"Do not repeat an operation that changed state; read its retained outcome through a paged or narrower read."})
    .to_string()
}

#[cfg(unix)]
fn controller_response(frame: &Value, success: bool, text: String) -> Result<Value> {
    let characters = text.chars().count();
    let (success, text) = if characters > CONTROLLER_REPLY_CHARS {
        (
            false,
            oversized_reply(&frame["operation"], success, characters),
        )
    } else {
        (success, text)
    };
    let mut response = json!({"schema":frame["schema"],"type":"controller_reply",
        "inputId":frame["inputId"],"sessionId":frame["sessionId"],"callId":frame["callId"],
        "success":success,"text":text});
    if serde_json::to_vec(&response)?.len() > 128 * 1024 {
        response["success"] = json!(false);
        response["text"] =
            json!("Controller result exceeds the worker frame. Inspect a smaller selection.");
    }
    Ok(response)
}

#[cfg(all(test, unix))]
mod controller_reply_bound_tests {
    use super::*;

    fn frame() -> Value {
        json!({"schema":"daimon-gateway.claude-turn/v2","inputId":"i","sessionId":"s","callId":3,
            "operation":"candidates"})
    }

    #[test]
    fn a_reply_within_the_bound_passes_unchanged() {
        let text = json!({"items":"x".repeat(CONTROLLER_REPLY_CHARS - 20)}).to_string();
        assert!(text.chars().count() <= CONTROLLER_REPLY_CHARS);
        let response = controller_response(&frame(), true, text.clone()).unwrap();
        assert_eq!(response["success"], true);
        assert_eq!(response["text"], json!(text));
    }

    #[test]
    fn an_oversized_reply_is_withheld_whole_with_a_paging_error() {
        // Characters, not bytes: a multibyte reply is measured as Claude sees it.
        let text = json!({"items":"🦉".repeat(CONTROLLER_REPLY_CHARS)}).to_string();
        let response = controller_response(&frame(), true, text).unwrap();
        assert_eq!(response["success"], false);
        let reply = response["text"].as_str().unwrap();
        assert!(reply.chars().count() < 1_000, "{reply}");
        let error: Value = serde_json::from_str(reply).unwrap();
        assert_eq!(error["kind"], "controller_reply_too_large");
        assert_eq!(error["operation"], "candidates");
        assert_eq!(error["operation_succeeded"], true);
        assert_eq!(error["limit"], CONTROLLER_REPLY_CHARS);
        assert!(error["paging"].as_str().unwrap().contains("next_cursor"));
    }
}

#[cfg(unix)]
fn worker_schema(engine: ForegroundEngine, acp_topic: bool) -> &'static str {
    match engine {
        ForegroundEngine::Claude => "daimon-gateway.claude-turn/v2",
        ForegroundEngine::Goose => "daimon-gateway.goose-turn/v1",
        ForegroundEngine::Muse => "daimon-gateway.muse-turn/v1",
        ForegroundEngine::Antigravity if acp_topic => "daimon-gateway.antigravity-turn/v2",
        ForegroundEngine::Qwen => "daimon-gateway.qwen-turn/v1",
        ForegroundEngine::MiniMax => "daimon-gateway.minimax-turn/v1",
        ForegroundEngine::Antigravity => "daimon-gateway.antigravity-turn/v1",
    }
}

/// The worker loop's state machine is large; it lives on the heap so every
/// caller's future (and the test threads' default stack) stays small.
#[cfg(unix)]
pub(in crate::app) async fn execute_worker(
    command: &[String],
    engine: ForegroundEngine,
    turn: WorkerTurn<'_, '_>,
    commit: impl FnOnce(Value) -> Result<bool>,
) -> Result<Value> {
    Box::pin(execute_worker_inner(command, engine, turn, commit)).await
}

#[cfg(unix)]
async fn execute_worker_inner(
    command: &[String],
    engine: ForegroundEngine,
    turn: WorkerTurn<'_, '_>,
    commit: impl FnOnce(Value) -> Result<bool>,
) -> Result<Value> {
    use std::{
        os::unix::process::CommandExt,
        process::Stdio,
        sync::atomic::{AtomicBool, Ordering},
        time::Duration,
    };
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::process::Command;

    enum Input {
        Pipe(tokio::process::ChildStdin),
        #[cfg(target_os = "linux")]
        Resident(resident::ResidentInput),
    }
    enum Output {
        Pipe(BufReader<tokio::process::ChildStdout>),
        #[cfg(target_os = "linux")]
        Resident(resident::ResidentOutput),
    }

    async fn send(input: &mut Input, value: Value) -> Result<()> {
        match input {
            Input::Pipe(input) => {
                let mut raw = serde_json::to_vec(&value)?;
                raw.push(b'\n');
                input.write_all(&raw).await?;
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Input::Resident(input) => input.send(value).await,
        }
    }

    async fn receive(output: &mut Output, schema: &str, id: &str, session: &str) -> Result<Value> {
        let decoded: Value = match output {
            Output::Pipe(output) => {
                let mut frame = Vec::new();
                let length = output.take(528_385).read_until(b'\n', &mut frame).await?;
                anyhow::ensure!(
                    length > 0 && frame.last() == Some(&b'\n'),
                    "Unconfirmed native worker frame"
                );
                serde_json::from_slice(&frame)?
            }
            #[cfg(target_os = "linux")]
            Output::Resident(output) => output.receive().await?,
        };
        anyhow::ensure!(
            decoded["schema"] == schema
                && decoded["inputId"] == id
                && decoded["sessionId"] == session,
            "native worker frame differs from the selected attempt"
        );
        Ok(decoded)
    }

    let schema = worker_schema(engine, turn.acp_topic.is_some());
    let WorkerTurn {
        id,
        session,
        resume,
        acp_topic,
        bounded_acp_resume,
        human_original,
        native_goal_command,
        native_goal_rearm,
        routed_human,
        routed_host_access,
        session_instructions,
        standing_identity,
        workspace,
        topic_id,
        selection,
        selected_profile,
        output_directory,
        history_seed,
        continuity_seed,
        continuity_history,
        interruption,
        project_checkpoint,
        project_checkpoint_required,
        relocation,
        text,
        attachments,
        body,
        cancel,
        shutdown,
        controller,
        mut steering,
        acceptance,
        mut progress,
        resident,
    } = turn;
    let agy = acp_topic
        .as_ref()
        .filter(|_| engine == ForegroundEngine::Antigravity);
    anyhow::ensure!(
        !cancel.is_cancelled(),
        "Native worker cancelled before preparation"
    );
    let fresh_native = uuid::Uuid::new_v4().to_string();
    let (mut input, mut output, mut local_process) = if let Some(config) = resident {
        #[cfg(target_os = "linux")]
        {
            let (input, output) = resident::launch(config, command, session).await?;
            (Input::Resident(input), Output::Resident(output), None)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = config;
            anyhow::bail!("Resident foreground transport requires Linux user systemd");
        }
    } else {
        let mut child_command = Command::new(&command[0]);
        child_command
            .args(&command[1..])
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        child_command.as_std_mut().process_group(0);
        let mut child = child_command.spawn().context("native worker unavailable")?;
        let group = OwnedProcessGroup(child.id().context("Missing native worker process")?);
        // Recorded beside the journal while it runs, so the next owner can
        // stop it if this Gateway dies without reaping it.
        let registration = crate::store::instance_takeover::register_worker_group(group.0);
        let input = child.stdin.take().context("Missing native worker input")?;
        let output = BufReader::new(
            child
                .stdout
                .take()
                .context("Missing native worker output")?,
        );
        (
            Input::Pipe(input),
            Output::Pipe(output),
            Some((child, group, registration)),
        )
    };
    let bounded_acp = matches!(engine, ForegroundEngine::Qwen | ForegroundEngine::MiniMax);
    let controller_closed = cancel.child_token();
    let lease = controller_closed.clone().drop_guard();
    // The 130-second bound covers preparation only. A committed Claude turn
    // of any kind (a paired original, host access, or a delegated session
    // request) belongs to its worker from then on: the console worker closes
    // it itself at its own turn deadline with an exact outcome, the SDK worker
    // keeps its own bound for limited turns, and an interruption or a lost
    // worker is still observed here. Cutting a delegated turn at 130 s while
    // its console kept working lost the reply and left the instruction
    // accepted without an owner (local turns 16262 and 16275, 2026-12-15).
    let allow_long_claude_turn = engine == ForegroundEngine::Claude;
    let committed_long_turn = AtomicBool::new(false);
    let negotiated_interrupt = AtomicBool::new(false);
    let deadline = tokio::time::sleep(native_worker_deadline());
    let exchange = async {
        let mut start = json!({"schema":schema,"type":"start","inputId":id,
            "sessionId":session,"text":text,"body":body});
        if engine == ForegroundEngine::Claude {
            if progress.is_some() {
                start["progressStream"] = json!(true);
            }
            if let Some(identity) = standing_identity {
                start["standingIdentity"] = json!(identity.text);
                if identity.identity_first {
                    start["standingIdentityFirst"] = json!(true);
                }
            }
            if !attachments.is_empty() {
                anyhow::ensure!(
                    (human_original || routed_host_access) && !native_goal_command,
                    "Attachments require an authenticated human turn"
                );
                start["attachments"] = json!(
                    attachments
                        .iter()
                        .map(|file| json!({
                            "path": file.path, "name": file.file_name, "mime": file.mime_type
                        }))
                        .collect::<Vec<_>>()
                );
            }
            if let Some(instructions) = session_instructions {
                start["sessionInstructions"] = json!(instructions);
            }
            if let Some(workspace) = workspace {
                let path = workspace
                    .to_str()
                    .context("Selected Claude workspace is not UTF-8")?;
                anyhow::ensure!(
                    workspace.is_absolute() && path.len() <= 4096,
                    "Invalid Claude workspace"
                );
                start["workspace"] = json!(path);
            }
            if let Some(relocation) = relocation {
                // Only the selected workspace can receive the relocated native session.
                anyhow::ensure!(
                    workspace.is_some(),
                    "Claude relocation requires the selected workspace"
                );
                start["relocation"] = json!({
                    "sessionId": relocation.session_id,
                    "from": relocation.from.to_str().context("Previous Claude workspace is not UTF-8")?,
                });
            }
            if let Some(topic) = topic_id {
                start["topicId"] = json!(topic.to_string());
            }
            if let Some(selection) = selection {
                start["selection"] = selection.clone();
            }
            if let Some(path) = output_directory {
                start["outputDirectory"] = json!(path);
            }
            if let Some(history) = history_seed {
                start["historySeed"] = history.clone();
            }
            if let Some(seed) = continuity_seed {
                anyhow::ensure!(
                    (human_original || routed_host_access || continuity_history)
                        && !native_goal_command,
                    "A continuity seed requires a full-access work turn"
                );
                start["continuitySeed"] = seed.clone();
            }
            start["freshNativeSessionId"] = json!(fresh_native);
            start["resume"] = json!(resume.first());
            if resume.len() > 1 {
                start["resumeAlternates"] = json!(&resume[1..]);
            }
            start["humanOriginal"] = json!(human_original);
            if native_goal_command {
                start["nativeGoalCommand"] = json!(true);
            }
            if let Some(expected) = native_goal_rearm {
                start["nativeGoalRearm"] = expected.clone();
            }
            if routed_human {
                start["routedHuman"] = json!(true);
                if routed_host_access {
                    start["routedHostAccess"] = json!(true);
                }
            }
            if controller.is_some() {
                start["controller"] = json!(true);
            }
            if let Some(checkpoint) = project_checkpoint {
                attach_claude_context(&mut start, "projectCheckpoint", json!(checkpoint))?;
            }
            anyhow::ensure!(
                !project_checkpoint_required || start.get("projectCheckpoint").is_some(),
                "Selected project recovery does not fit the Claude worker input"
            );
            if let Some(interruption) = interruption {
                attach_claude_context(&mut start, "interruption", interruption.clone())?;
            }
        }
        // agy and Muse place these exact bytes at their system prompt rank and
        // read back the digest; Claude carries it in its own fields above.
        let portable_identity = standing_identity
            .filter(|_| agy.is_some() || engine == ForegroundEngine::Muse)
            .map(|identity| identity.sha256());
        if let Some(identity) = standing_identity
            && portable_identity.is_some()
        {
            start["standingIdentity"] = json!(identity.text);
        }
        if let Some(topic) = &acp_topic {
            start["workspace"] = json!(topic.workspace);
            start["resumeNativeSessionId"] = json!(topic.native_session_id);
            if let Some(store_id) = topic.store_id {
                start["storeId"] = json!(store_id);
            }
            if let Some(lean) = topic.lean_resume
                && engine == ForegroundEngine::Muse
                && topic.native_session_id.is_some()
            {
                start["leanResume"] = lean.clone();
            }
            if let Some(id) = topic.topic_id {
                start["topicId"] = json!(id.to_string());
            }
        }
        if let Some(profile) = selected_profile {
            anyhow::ensure!(
                engine.harness() == profile.harness,
                "Topic worker selection changed"
            );
            if engine == ForegroundEngine::Claude {
                start["subscriptionRequired"] = json!(true);
            }
            if agy.is_some() {
                start["selectedProfile"] = json!({"model":profile.model,"effort":profile.effort});
            }
        }
        if engine == ForegroundEngine::Muse {
            if !attachments.is_empty() {
                start["attachments"] = json!(
                    attachments
                        .iter()
                        .map(|file| json!({
                            "path": file.path, "mime": file.mime_type,
                        }))
                        .collect::<Vec<_>>()
                );
            }
            if let Some(path) = output_directory {
                start["outputDirectory"] = json!(path);
            }
        }
        if agy.is_some() {
            if controller.is_some() {
                start["controller"] = json!(true);
            }
            if !attachments.is_empty() {
                start["attachments"] = json!(
                    attachments
                        .iter()
                        .map(|file| json!({
                            "path": file.path, "mime": file.mime_type,
                        }))
                        .collect::<Vec<_>>()
                );
            }
        }
        if matches!(engine, ForegroundEngine::Qwen | ForegroundEngine::MiniMax) {
            let path = workspace
                .and_then(std::path::Path::to_str)
                .filter(|path| path.len() <= 4096 && std::path::Path::new(path).is_absolute())
                .context("Selected ACP workspace is invalid")?;
            start["workspace"] = json!(path);
            start["resume"] = json!(bounded_acp_resume);
            if controller.is_some() {
                start["controller"] = json!(true);
            }
        }
        send(&mut input, start).await?;
        let mut frame = receive(&mut output, schema, id, session).await?;
        let mut native_session = None;
        let mut negotiated_steering = false;
        let mut negotiated_modes: Option<super::steer_modes::SteerModes> = None;
        let mut live_correction_replies = false;
        let mut live_goal_clear = None;
        let mut pending_goal_clear = None;
        let mut goal_clear_writes = 0;
        let mut observe_acceptance = false;
        let mut negotiated_progress = false;
        let mut muse_command = None;
        if frame["type"] == "prepare_submission" {
            let observed = frame.get("nativeSessionId");
            let selected = match engine {
                ForegroundEngine::Claude => {
                    let scope = frame["sessionScope"]
                        .as_str()
                        .filter(|value| valid_claude_scope(value))
                        .context("Claude preparation omitted its authorization scope")?;
                    // The owner-selected worker can attest a new account scope
                    // for a previously offered native session. The predecessor
                    // must be one of this attempt's verified continuations.
                    let prior_scope = frame.get("previousSessionScope");
                    let expected = if let Some(previous) = prior_scope {
                        resume
                            .iter()
                            .find(|prior| {
                                previous.as_str() == Some(prior.scope.as_str())
                                    && prior.scope != scope
                            })
                            .context(
                                "Claude account transition did not match an offered native scope",
                            )?
                            .session_id
                            .as_str()
                    } else {
                        resume
                            .iter()
                            .find(|prior| prior.scope == scope)
                            .map_or(fresh_native.as_str(), |prior| prior.session_id.as_str())
                    };
                    anyhow::ensure!(
                        observed.and_then(Value::as_str) == Some(expected),
                        "Claude preparation returned another native session"
                    );
                    expected
                }
                ForegroundEngine::Muse => observed
                    .and_then(Value::as_str)
                    .filter(|id| {
                        uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == *id)
                    })
                    .context("Muse preparation omitted the native session")?,
                ForegroundEngine::Qwen | ForegroundEngine::MiniMax => {
                    let native = observed
                        .and_then(Value::as_str)
                        .context("ACP preparation omitted its native session")?;
                    anyhow::ensure!(
                        bounded_acp_resume
                            .or((engine == ForegroundEngine::Qwen).then_some(session))
                            .is_none_or(|expected| expected == native),
                        "ACP preparation returned another native session"
                    );
                    native
                }
                ForegroundEngine::Goose => observed
                    .and_then(Value::as_str)
                    .context("Goose preparation omitted its native session")?,
                ForegroundEngine::Antigravity if agy.is_some() => observed
                    .and_then(Value::as_str)
                    .filter(|id| {
                        uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == *id)
                    })
                    .context("agy preparation omitted its native session")?,
                ForegroundEngine::Antigravity
                    if observed.and_then(Value::as_str) == Some(session) =>
                {
                    session
                }
                ForegroundEngine::Antigravity => {
                    anyhow::bail!(
                        "Antigravity preparation did not attest the selected native session"
                    )
                }
            };
            let mut prepared = json!({"native_session_id":selected});
            #[cfg(target_os = "linux")]
            if let Output::Resident(output) = &output {
                prepared["residentAttempt"] = json!(session);
                prepared["residentOutputCursor"] = json!(output.cursor());
            }
            if engine == ForegroundEngine::Muse {
                let id = frame["commandId"]
                    .as_str()
                    .filter(|id| {
                        uuid::Uuid::parse_str(id).is_ok_and(|uuid| {
                            uuid.get_version_num() == 7 && uuid.to_string() == *id
                        })
                    })
                    .context("Muse preparation omitted the MSP command ID")?;
                prepared["native_command_id"] = json!(id);
                muse_command = Some(id.to_owned());
            }
            if engine == ForegroundEngine::Claude {
                prepared["native_session_scope"] = frame["sessionScope"].clone();
                let requested = workspace.and_then(std::path::Path::to_str);
                anyhow::ensure!(
                    frame["workspace"].as_str() == requested,
                    "Claude preparation omitted or changed the selected workspace"
                );
                if let Some(path) = requested {
                    prepared["workspace"] = json!(path);
                }
            }
            if let Some(topic) = &acp_topic {
                // A Muse lean start replaces the offered session with a fresh
                // one only within the exact threshold and seed Gateway offered.
                let lean = match (frame.get("leanResume"), topic.lean_resume) {
                    (None, _) => None,
                    (Some(receipt), Some(offer)) => Some(
                        lean_resume_receipt(
                            engine,
                            offer,
                            receipt,
                            topic.native_session_id,
                            selected,
                        )
                        .context("Muse lean resume receipt does not match the offer")?,
                    ),
                    (Some(_), None) => anyhow::bail!("Unoffered lean resume"),
                };
                anyhow::ensure!(
                    (lean.is_some()
                        || topic
                            .native_session_id
                            .is_none_or(|expected| expected == selected))
                        && frame["workspace"].as_str() == Some(topic.workspace)
                        && frame["storeId"].as_str() == topic.store_id,
                    "ACP preparation changed the selected session, workspace or store"
                );
                if let Some(lean) = lean {
                    prepared["lean_resume"] = lean;
                }
                anyhow::ensure!(
                    agy.is_none()
                        || frame["standingIdentitySha256"].as_str() == portable_identity.as_deref(),
                    "Antigravity did not attest the selected standing identity"
                );
                prepared["adapter"] = json!(match engine {
                    ForegroundEngine::Muse => "msp",
                    ForegroundEngine::Antigravity => "agy",
                    _ => "goose",
                });
                prepared["workspace"] = json!(topic.workspace);
                if let Some(store_id) = topic.store_id {
                    prepared["store_id"] = json!(store_id);
                }
            }
            if matches!(engine, ForegroundEngine::Qwen | ForegroundEngine::MiniMax) {
                let requested = workspace.and_then(std::path::Path::to_str);
                anyhow::ensure!(
                    frame["workspace"].as_str() == requested,
                    "ACP preparation omitted or changed the selected workspace"
                );
                prepared["workspace"] = json!(requested);
            }
            let committed = commit(prepared)?;
            let allow_long_portable_turn = committed
                && (agy.is_some() || bounded_acp || engine == ForegroundEngine::Muse)
                && (human_original || routed_host_access)
                && frame["longTurn"] == true;
            if committed {
                native_session = Some(selected.to_owned());
                committed_long_turn.store(
                    allow_long_claude_turn || allow_long_portable_turn,
                    Ordering::Relaxed,
                );
            }
            let mut decision = json!({"schema":schema,"type":"submission_decision",
                "inputId":id,"sessionId":session,"committed":committed});
            if allow_long_portable_turn {
                decision["longTurn"] = json!(true);
            }
            observe_acceptance = committed
                && acceptance.as_ref().is_some_and(|receipt| {
                    frame["inputAcceptance"] == true
                        && (!receipt.require_work || frame["workAcceptance"] == true)
                });
            if observe_acceptance {
                decision["observeAcceptance"] = json!(true);
                if acceptance
                    .as_ref()
                    .is_some_and(|receipt| receipt.require_work)
                {
                    decision["requireWork"] = json!(true);
                }
            }
            if committed && progress.is_some() && frame["progressStream"] == true {
                negotiated_progress = true;
                decision["progressStream"] = json!(true);
            }
            if committed && steering.is_some() && frame["steering"] == true {
                negotiated_steering = true;
                decision["steering"] = json!(true);
                // Live correction replies and goal controls belong to a routed
                // instruction's journal; a general turn takes ordinary input.
                let routed_steer = steering.as_deref().is_some_and(|s| s.routed().is_some());
                live_correction_replies = engine == ForegroundEngine::Claude
                    && routed_steer
                    && frame["liveCorrectionReplies"] == true;
                if live_correction_replies {
                    decision["liveCorrectionReplies"] = json!(true);
                }
                if engine == ForegroundEngine::Claude
                    && routed_steer
                    && native_goal_command
                    && frame["liveGoalClear"] == true
                    && let Some(condition) = crate::interaction::claude_live_goal_condition(text)
                {
                    decision["liveGoalClear"] = json!(true);
                    live_goal_clear = Some(condition);
                }
            }
            if committed
                && frame["targetedInterrupt"] == true
                // The Claude console offers its native interrupt key for every
                // paired or host-access turn, with or without live steering;
                // the SDK worker offers it only with steering.
                && (engine == ForegroundEngine::Claude
                    || acp_topic.is_some()
                    || matches!(engine, ForegroundEngine::Qwen | ForegroundEngine::MiniMax))
            {
                negotiated_interrupt.store(true, Ordering::Relaxed);
                decision["targetedInterrupt"] = json!(true);
            }
            if negotiated_steering
                && engine == ForegroundEngine::Claude
                && let Some(modes) = super::steer_modes::SteerModes::from_frame(&frame)
            {
                negotiated_modes = Some(modes);
                decision["steerToolCancel"] = json!(true);
                if !frame["steerModes"].is_null() {
                    decision["steerModes"] = modes.wire();
                }
            }
            send(&mut input, decision).await?;
            frame = Value::Null;
        }
        let mut next_call = 1;
        let mut steer_ready = false;
        let mut interrupt_sent = false;
        let interrupt_command =
            json!({"schema":schema,"type":"interrupt","inputId":id,"sessionId":session});
        let mut steer_results = Vec::new();
        let mut accepted_steers = std::collections::HashSet::new();
        loop {
            if frame.is_null() {
                let next = receive(&mut output, schema, id, session);
                tokio::pin!(next);
                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled(), if negotiated_interrupt.load(Ordering::Relaxed) && !interrupt_sent => {
                            anyhow::ensure!(!shutdown.is_cancelled(),
                                "Native worker stopped for Gateway shutdown");
                            send(&mut input, interrupt_command.clone()).await?;
                            interrupt_sent = true;
                        }
                        observed = &mut next => {
                            frame = observed?;
                            break;
                        }
                        request = async {
                            match steering.as_deref_mut().filter(|_| steer_ready && !interrupt_sent) {
                                Some(adapter) => adapter.receiver.recv().await,
                                None => std::future::pending().await,
                            }
                        } => {
                            let Some(request) = request else {
                                steer_ready = false;
                                continue;
                            };
                            let adapter = steering.as_deref_mut().expect("selected steer adapter");
                            if let Some(condition) = live_goal_clear.as_deref().filter(|_|
                                crate::interaction::ClaudeGoalClear::from_command(&request.text).is_some())
                            {
                                if pending_goal_clear.is_some() || goal_clear_writes >= MAX_WORKER_STEERS {
                                    let _ = request.response.send(Err(crate::codex::CodexSteerError::Rejected(
                                        "Another goal control is already being verified".into())));
                                    continue;
                                }
                                match adapter.authorize(&request).await {
                                    Ok(operation) => {
                                        send(&mut input, json!({"schema":schema,"type":"goal_clear",
                                            "inputId":id,"sessionId":session,"operationId":operation,
                                            "nativeSessionId":native_session,"condition":condition})).await?;
                                        goal_clear_writes += 1;
                                        pending_goal_clear = Some((operation, request.response));
                                    }
                                    Err(error) => {
                                        let _ = request.response.send(Err(crate::codex::CodexSteerError::Rejected(error.to_string())));
                                    }
                                }
                            } else if engine == ForegroundEngine::Claude
                                && crate::interaction::ClaudeGoalClear::from_command(&request.text).is_some()
                            {
                                let _ = request.response.send(Err(crate::codex::CodexSteerError::Rejected(
                                    "This turn cannot accept another goal control".into())));
                            } else if let Some(wire) = adapter.prepare(request).await {
                                let mut steer = json!({"schema":schema,"type":"steer",
                                    "inputId":id, "sessionId":session, "id":wire.0, "text":wire.1});
                                if let Some(kind) = negotiated_modes
                                    .and_then(|modes| adapter.priority_kind(&wire.0, modes))
                                {
                                    steer["priority"] = json!("human");
                                    steer["kind"] = json!(kind);
                                }
                                send(&mut input, steer).await?;
                            }
                        }
                    }
                }
            }
            if frame["type"] == "native_progress" && negotiated_progress {
                if let Some(progress) = progress.as_mut() {
                    progress.receive(&frame["progress"], true);
                }
                frame = Value::Null;
                continue;
            }
            if frame["type"] == "input_accepted" {
                anyhow::ensure!(
                    observe_acceptance && frame.as_object().is_some_and(|object| object.len() == 5),
                    "Unexpected native input receipt"
                );
                let receipt = acceptance
                    .as_ref()
                    .context("No native receipt destination")?;
                let native = native_session
                    .as_deref()
                    .context("No committed native session")?;
                anyhow::ensure!(
                    frame["nativeSessionId"].as_str() == Some(native),
                    "Native input receipt differs from the committed turn"
                );
                if let Some(progress) = progress.as_ref() {
                    progress.working();
                }
                #[cfg(target_os = "linux")]
                let resident_position = match &output {
                    Output::Resident(output) => Some((session, output.cursor())),
                    Output::Pipe(_) => None,
                };
                #[cfg(not(target_os = "linux"))]
                let resident_position = None;
                // A withdrawal or reset may fence this receipt after dispatch.
                // Keep collecting the exposed worker's outcome in that case.
                match receipt.input {
                    AcceptanceInput::Routed(input) => {
                        if receipt.shared.store.record_routed_input_acceptance(
                            input,
                            receipt.local_turn,
                            native,
                            receipt
                                .shared
                                .config
                                .interaction
                                .as_ref()
                                .map(|config| config.entry()),
                            resident_position,
                        )? {
                            super::topic_publications::wake(receipt.shared.clone(), input.target);
                            // A visible handoff also tells its caller topic that work started.
                            let _ =
                                super::topic_publications::recover_handoffs(receipt.shared.clone());
                        }
                    }
                    AcceptanceInput::General(input) => {
                        let _ = resident_position;
                        if receipt.shared.store.record_portable_input_acceptance(
                            input,
                            receipt.local_turn,
                            native,
                        )? {
                            // Sends the acceptance reaction of a Telegram original.
                            super::topic_publications::wake(receipt.shared.clone(), input.entry);
                        }
                    }
                }
                observe_acceptance = false;
                frame = Value::Null;
                continue;
            }
            if frame["type"] == "steer_ready" {
                anyhow::ensure!(
                    negotiated_steering
                        && !steer_ready
                        && native_session.is_some()
                        && frame.as_object().is_some_and(|object| object.len() == 4),
                    "Invalid native steering readiness"
                );
                let adapter = steering
                    .as_deref()
                    .context("Unexpected native steering readiness")?;
                steer_ready = true;
                *adapter
                    .active
                    .steer_modes
                    .lock()
                    .expect("steer mode mutex poisoned") = negotiated_modes;
                *adapter
                    .active
                    .claude_goal_clear
                    .lock()
                    .expect("goal control mutex poisoned") = live_goal_clear.clone();
                match adapter.routed() {
                    Some(root) => super::routing::started(
                        adapter.app,
                        root.target,
                        id,
                        adapter.active.clone(),
                    )?,
                    // The general's ingress and return sinks offer later
                    // inputs to this turn from now until it ends.
                    None => adapter.install_general(),
                }
                frame = Value::Null;
                continue;
            }
            if frame["type"] == "goal_control_result" {
                let (operation, response) = pending_goal_clear
                    .take()
                    .context("No submitted Claude goal control")?;
                let condition = live_goal_clear
                    .as_deref()
                    .context("Claude live goal control was not negotiated")?;
                let adapter = steering
                    .as_deref()
                    .context("No owning Claude goal collector")?;
                let root = adapter
                    .routed()
                    .context("No owning Claude goal collector")?;
                let result = settle_claude_goal_control(
                    adapter.app,
                    root,
                    adapter.active.turn_id,
                    &operation,
                    condition,
                    &frame,
                )?;
                if frame["phase"] != "known_unsent" {
                    live_goal_clear = None;
                    adapter
                        .active
                        .claude_goal_clear
                        .lock()
                        .expect("goal control mutex poisoned")
                        .take();
                }
                let _ = response.send(result);
                frame = Value::Null;
                continue;
            }
            if frame["type"] == "steer_accepted" {
                let adapter = steering
                    .as_deref_mut()
                    .filter(|_| steer_ready)
                    .context("Unexpected native steering receipt")?;
                let ids = frame["ids"]
                    .as_array()
                    .filter(|ids| !ids.is_empty() && ids.len() <= MAX_WORKER_STEERS)
                    .context("Invalid native steering receipt")?;
                anyhow::ensure!(
                    frame.as_object().is_some_and(|object| object.len() == 5),
                    "Invalid native steering receipt"
                );
                let mut selected = Vec::with_capacity(ids.len());
                for id in ids {
                    let id = id.as_str().context("Invalid native correction ID")?;
                    anyhow::ensure!(
                        adapter.sent.iter().any(|(sent, _)| sent == id) && !selected.contains(&id),
                        "The native worker acknowledged an unknown or duplicate steer"
                    );
                    selected.push(id);
                }
                let target = if let Some(root) = adapter.routed() {
                    let receipts = super::silence::steers_awaiting_receipt(
                        &adapter.app.shared,
                        root.human_id,
                        &selected,
                    );
                    adapter.app.shared.store.acknowledge_claude_steer(
                        root,
                        adapter.active.turn_id,
                        &selected,
                        adapter
                            .app
                            .shared
                            .config
                            .interaction
                            .as_ref()
                            .map(|config| config.entry()),
                        false,
                    )?;
                    // Held attributed inputs may enter after this native boundary.
                    super::routing::steers_settled(
                        adapter.app,
                        root.target,
                        &adapter.active,
                        &selected,
                    );
                    let native_goal = adapter
                        .active
                        .claude_goal_clear
                        .lock()
                        .expect("goal control mutex poisoned")
                        .is_some();
                    super::silence::steer_receipts(
                        &adapter.app.shared,
                        root.target,
                        root.human_id,
                        native_goal,
                        &receipts,
                    );
                    root.target
                } else {
                    let native = native_session
                        .as_deref()
                        .context("No committed native session")?;
                    adapter.accept_general(&selected, native)?
                };
                accepted_steers.extend(selected.into_iter().map(str::to_owned));
                super::topic_publications::wake(adapter.app.shared.clone(), target);
                frame = Value::Null;
                continue;
            }
            if frame["type"] == "steer_reply" {
                anyhow::ensure!(live_correction_replies, "Unexpected live correction reply");
                let adapter = steering
                    .as_deref()
                    .filter(|_| steer_ready)
                    .context("Unexpected live correction reply")?;
                let root = adapter
                    .routed()
                    .context("Unexpected live correction reply")?;
                publish_live_claude_correction(
                    adapter.app,
                    root,
                    adapter.active.turn_id,
                    &frame,
                    &accepted_steers,
                )?;
                frame = Value::Null;
                continue;
            }
            if frame["type"] == "steer_result" {
                anyhow::ensure!(steer_ready && steer_results.len() < MAX_WORKER_STEERS
                    && frame.as_object().is_some_and(|object| object.len() == 6)
                    && frame["ids"].as_array().is_some_and(|ids| !ids.is_empty() && ids.len() <= MAX_WORKER_STEERS)
                    && (frame["text"].is_null() || frame["text"].as_str().is_some_and(|text| !text.trim().is_empty() && text.len() <= 65536)),
                    "Invalid native steering result");
                steer_results.push(json!({"ids":frame["ids"].take(),"text":frame["text"].take()}));
                frame = Value::Null;
                continue;
            }
            if frame["type"] == "steer_tool_decision" {
                anyhow::ensure!(
                    negotiated_modes.is_some() && steer_ready,
                    "Unexpected native steer tool decision"
                );
                log_steer_tool_decision(&frame);
                frame = Value::Null;
                continue;
            }
            if frame["type"] == "steer_stop" {
                let (stop, reason) = steer_stop(&frame)
                    .filter(|_| negotiated_modes.is_some() && steer_ready)
                    .context("Unexpected native stop order")?;
                anyhow::ensure!(
                    !accepted_steers.contains(stop)
                        && steering
                            .as_deref_mut()
                            .is_some_and(|adapter| adapter.withdraw_stop(stop)),
                    "The native worker withheld an unknown or accepted correction"
                );
                log_stop_order(reason);
                if negotiated_interrupt.load(Ordering::Relaxed) && !interrupt_sent {
                    send(&mut input, interrupt_command.clone()).await?;
                    interrupt_sent = true;
                }
                frame = Value::Null;
                continue;
            }
            if frame["type"] != "controller_call" {
                break;
            }
            let owner = controller
                .as_ref()
                .context("Worker has no controller access")?;
            let native = native_session
                .as_ref()
                .context("Worker has no recorded execution")?;
            anyhow::ensure!(
                controller_frame_matches(&frame, native, next_call),
                "Invalid native controller call"
            );
            if (agy.is_some() || bounded_acp) && interrupt_sent {
                next_call += 1;
                frame = Value::Null;
                continue;
            }
            #[cfg(target_os = "linux")]
            if let Output::Resident(_) = output {
                anyhow::ensure!(
                    matches!(
                        owner.app.shared.store.claim_resident_controller(
                            owner.local_turn,
                            session,
                            next_call,
                            &frame
                        )?,
                        ResidentControllerClaim::Fresh
                    ),
                    "Resident controller call was already retained"
                );
            }
            let request = ToolInvocation {
                local_turn: owner.local_turn,
                harness: engine.harness(),
                native_session: native.clone(),
                native_turn: id.to_owned(),
                tool: "interaction_controller".into(),
                namespace: None,
                arguments: json!({"operation":frame["operation"],"arguments":frame["arguments"]}),
            };
            let result = if owner.routed {
                super::session_requests::tool_call(
                    owner.app.clone(),
                    owner.key,
                    owner.human,
                    request,
                    controller_closed.clone(),
                    Some(owner.local_turn),
                )
            } else {
                super::dialogue::tool_call(
                    owner.app.clone(),
                    owner.key,
                    owner.human,
                    request,
                    controller_closed.clone(),
                )
            };
            let reply = tokio::select! {
                biased;
                _ = cancel.cancelled(), if (agy.is_some() || bounded_acp) && negotiated_interrupt.load(Ordering::Relaxed) => {
                    anyhow::ensure!(!shutdown.is_cancelled(),
                        "Native worker stopped for Gateway shutdown");
                    send(&mut input, interrupt_command.clone()).await?;
                    interrupt_sent = true;
                    next_call += 1;
                    frame = Value::Null;
                    continue;
                }
                reply = result => reply.context("Native controller result unavailable; inspect retained effects")?,
            };
            let response = controller_response(&frame, reply.success, reply.text)?;
            #[cfg(target_os = "linux")]
            if let Output::Resident(_) = output {
                owner.app.shared.store.settle_resident_controller(
                    owner.local_turn,
                    session,
                    next_call,
                    &response,
                )?;
            }
            send(&mut input, response).await?;
            next_call += 1;
            frame = Value::Null;
        }
        let outcome = frame["outcome"].take();
        anyhow::ensure!(
            frame["type"] == "outcome"
                && (outcome["phase"] == "not_submitted"
                    || (submitted_worker_outcome_matches(
                        engine,
                        native_session.as_deref(),
                        muse_command.as_deref(),
                        interrupt_sent,
                        acp_topic.is_some(),
                        &outcome,
                    ) && muse_identity_read_back(
                        engine,
                        portable_identity.as_deref(),
                        &outcome
                    ))),
            "Unconfirmed native worker outcome"
        );
        match &mut output {
            Output::Pipe(_) => {
                let (child, _, _) = local_process
                    .as_mut()
                    .context("Missing owned worker process")?;
                anyhow::ensure!(
                    child.wait().await?.success(),
                    "native worker exited without a verified outcome"
                );
            }
            #[cfg(target_os = "linux")]
            Output::Resident(output) => output.finish().await?,
        }
        let mut outcome = outcome;
        if let Some(object) = outcome.as_object_mut() {
            object.remove("resumeUnavailableBody");
            object.remove("contextUnavailable");
            object.remove("steerResults");
            object.remove("residentAttempt");
            object.remove("residentOutputCursor");
            object.remove("residentSchema");
            #[cfg(target_os = "linux")]
            if let Output::Resident(output) = &output {
                object.insert("residentAttempt".into(), json!(session));
                object.insert("residentSchema".into(), json!(schema));
                object.insert("residentOutputCursor".into(), json!(output.cursor()));
            }
        }
        if negotiated_steering {
            let adapter = steering
                .as_deref_mut()
                .context("Missing native steering adapter")?;
            adapter.validate_outcome(&outcome, &steer_results, &accepted_steers)?;
            outcome["steerResults"] = json!(steer_results);
        }
        if outcome["reason"] == "claude_resume_session_missing"
            && let Some(unavailable) = outcome.get("resumeUnavailable")
        {
            anyhow::ensure!(
                engine == ForegroundEngine::Claude
                    && outcome["phase"] == "not_submitted"
                    && native_session.is_none()
                    && resume.iter().any(|prior| {
                        unavailable["scope"].as_str() == Some(prior.scope.as_str())
                            && unavailable["sessionId"].as_str() == Some(prior.session_id.as_str())
                    }),
                "Missing Claude history does not match a selected candidate"
            );
            outcome["resumeUnavailableBody"] = body.clone();
        }
        Ok(outcome)
    };
    let result = tokio::select! {
        biased;
        _ = async {
            cancel.cancelled().await;
            if negotiated_interrupt.load(Ordering::Relaxed)
                && !shutdown.is_cancelled()
            {
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
        } => Err(anyhow::anyhow!("Native worker cancelled")),
        _ = async {
            deadline.await;
            if committed_long_turn.load(Ordering::Relaxed) {
                std::future::pending::<()>().await;
            }
        } => Err(anyhow::anyhow!("native worker deadline")),
        result = exchange => result,
    };
    drop(lease);
    #[cfg(target_os = "linux")]
    if !shutdown.is_cancelled()
        && result.is_err()
        && let Input::Resident(input) = &input
        && input.abort().await.is_err()
    {
        tracing::warn!("Resident worker abort remains unconfirmed");
    }
    if let Some((mut child, group, registration)) = local_process {
        drop(group);
        let _ = child.wait().await;
        drop(registration);
    }
    result
}

/// Harnesses whose running native turn takes a human original at a safe
/// boundary (Claude console/SDK, Muse, Qwen and MiniMax turn steering). Codex
/// steers through its own turn/steer handle; Antigravity has no safe point and
/// queues with a visible status.
pub(super) fn human_steerable_engine(engine: ForegroundEngine) -> bool {
    matches!(
        engine,
        ForegroundEngine::Claude
            | ForegroundEngine::Qwen
            | ForegroundEngine::MiniMax
            | ForegroundEngine::Muse
    )
}

fn supports_attributed_steering(engine: ForegroundEngine, author: Option<&Value>) -> bool {
    matches!(
        engine,
        ForegroundEngine::Claude | ForegroundEngine::Qwen | ForegroundEngine::MiniMax
    ) && author.is_some_and(|value| {
        matches!(
            value["kind"].as_str(),
            Some("session_request" | "session_result")
        )
    })
}

fn settle_claude_goal_control(
    app: &super::App,
    root: &crate::interaction::Instruction,
    local: i64,
    operation: &str,
    condition: &str,
    frame: &Value,
) -> Result<crate::codex::CodexSteerResponse> {
    use crate::codex::CodexSteerError;

    anyhow::ensure!(
        frame["operationId"] == operation
            && frame.as_object().is_some_and(
                |fields| fields.len() == if frame["phase"] == "applied" { 7 } else { 6 }
            ),
        "Invalid Claude goal control receipt"
    );
    Ok(match frame["phase"].as_str() {
        Some("applied") => {
            let receipt = frame["nativeReceiptId"]
                .as_str()
                .context("Claude omitted the clear receipt")?;
            let deliveries = app.shared.store.settle_live_claude_goal_clear(
                root,
                local,
                uuid::Uuid::parse_str(operation)?,
                uuid::Uuid::parse_str(receipt)?,
                condition,
                app.shared
                    .config
                    .interaction
                    .as_ref()
                    .map(|config| config.entry()),
            )?;
            super::routing::publish_results(app, root.human_id, deliveries);
            super::topic_publications::wake(app.shared.clone(), root.target);
            Ok(Some(format!("gateway:claude:{}", root.id)))
        }
        Some("known_unsent") => Err(CodexSteerError::Rejected(
            "Claude did not submit the goal control".into(),
        )),
        Some("uncertain") => Err(CodexSteerError::Undetermined(
            "Claude did not confirm the goal control".into(),
        )),
        _ => anyhow::bail!("Invalid Claude goal control receipt"),
    })
}

impl<'a> WorkerSteering<'a> {
    /// Steering of one turn of the Claude-served general conversation. It is
    /// offered to later inputs only after the worker reports readiness.
    pub(in crate::app) fn general(
        app: &'a super::App,
        key: crate::models::SessionKey,
        human: i64,
        session: i64,
        workspace: &'a std::path::Path,
        local: i64,
    ) -> Self {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        Self {
            app,
            root: SteerRoot::General(GeneralSteerRoot {
                key,
                human,
                session,
            }),
            workspace,
            active: super::ActiveTurnSteerHandle {
                harness: Harness::Claude,
                turn_id: local,
                attributed_root: false,
                claude_goal_clear: Default::default(),
                physical_turn: Default::default(),
                sender,
                attachments: Default::default(),
                controller_hint: None,
                steer_gate: Default::default(),
                steer_modes: Default::default(),
            },
            receiver,
            sent: Vec::new(),
            human_ids: Vec::new(),
        }
    }

    fn routed(&self) -> Option<&'a crate::interaction::Instruction> {
        match self.root {
            SteerRoot::Routed(root) => Some(root),
            SteerRoot::General(_) => None,
        }
    }

    /// Offer this general turn to later inputs (see `AppShared::general_steer`).
    fn install_general(&self) {
        *self
            .app
            .shared
            .general_steer
            .lock()
            .expect("general steer mutex poisoned") = Some(self.active.clone());
    }

    /// Record the worker's receipt for general steers and answer their
    /// submitters. Returns the general's key for publication wakeups.
    fn accept_general(&mut self, ids: &[&str], native: &str) -> Result<crate::models::SessionKey> {
        let SteerRoot::General(general) = &self.root else {
            anyhow::bail!("Not a general steering turn");
        };
        self.app.shared.store.general_steers_accepted(
            general.session,
            general.human,
            self.active.turn_id,
            ids,
        )?;
        for id in ids {
            if let Some((_, response)) = self.sent.iter_mut().find(|(sent, _)| sent == id)
                && let Some(response) = response.take()
            {
                let _ = response.send(Ok(Some(native.to_owned())));
            }
        }
        Ok(general.key)
    }

    /// Withdraw the general turn from later inputs, then settle every steer
    /// that has no native receipt yet.
    pub(in crate::app) fn finish_general(self, outcome: &Value) -> Result<()> {
        {
            let mut slot = self
                .app
                .shared
                .general_steer
                .lock()
                .expect("general steer mutex poisoned");
            if slot
                .as_ref()
                .is_some_and(|active| active.turn_id == self.active.turn_id)
            {
                *slot = None;
            }
        }
        self.resolve(outcome)
    }

    async fn authorize(&self, request: &crate::codex::CodexSteerRequest) -> Result<String> {
        let requested = request
            .client_message_id
            .as_deref()
            .context("Steer ID missing")?;
        let id = match &self.root {
            SteerRoot::Routed(_) => requested,
            SteerRoot::General(_) => {
                let wire = requested
                    .strip_prefix(GENERAL_HUMAN_STEER)
                    .or_else(|| requested.strip_prefix(GENERAL_RETURN_STEER))
                    .filter(|id| uuid::Uuid::parse_str(id).is_ok_and(|u| u.to_string() == *id))
                    .context("General steering requires a retained original or delivery")?;
                // A native goal command keeps its own turn.
                anyhow::ensure!(
                    !crate::interaction::native_claude_goal(&request.text)
                        && request.admission_check.is_some(),
                    "General steering requires a bounded ordinary input"
                );
                wire
            }
        };
        anyhow::ensure!(
            self.sent.len() < MAX_WORKER_STEERS
                && !self.sent.iter().any(|(sent, _)| sent == id)
                && request.images.is_empty()
                && request.goal.is_none()
                && request.observation.is_none()
                && request.tool_output.is_none()
                && !request.text.trim().is_empty()
                && request.text.len() <= 16 * 1024,
            "Native steering requires a bounded ordinary input"
        );
        if let Some(check) = &request.admission_check {
            check.check().await?;
        }
        let SteerRoot::Routed(root) = self.root else {
            return Ok(id.to_owned());
        };
        let request_goal_clear = (self.active.harness == Harness::Claude)
            .then(|| crate::interaction::ClaudeGoalClear::from_command(&request.text))
            .flatten();
        anyhow::ensure!(
            self.app.shared.store.routed_worker_steer_allowed(
                root,
                self.active.turn_id,
                id,
                self.workspace,
                request_goal_clear.is_some(),
            )?,
            "Native steering admission changed"
        );
        if let Some(action) = request_goal_clear {
            let original = self
                .app
                .shared
                .store
                .interaction_instruction(id, root.human_id)?
                .context("Claude goal control has no retained original")?;
            anyhow::ensure!(
                crate::interaction::ClaudeGoalClear::from_command(&original.text) == Some(action),
                "Claude goal control differs from the retained original"
            );
        }
        Ok(id.to_owned())
    }

    /// The steer kind of a paired human's direct original whose mode is
    /// not "off"; the console may then deliver it early or stop the turn.
    fn priority_kind(
        &self,
        id: &str,
        modes: super::steer_modes::SteerModes,
    ) -> Option<&'static str> {
        let root = match self.root {
            SteerRoot::Routed(root) => root,
            // The general's portable originals are the paired human's text.
            SteerRoot::General(_) => {
                return self
                    .human_ids
                    .iter()
                    .any(|human| human == id)
                    .then(|| modes.kind(false))
                    .flatten();
            }
        };
        let store = &self.app.shared.store;
        if !store
            .interaction_paired_original(id, root.human_id)
            .unwrap_or(false)
        {
            return None;
        }
        let voice = store
            .interaction_source(id, root.human_id)
            .ok()?
            .transcription
            .is_some();
        modes.kind(voice)
    }

    /// A paired stop order the console withheld from the native turn. It is
    /// returned to the queue, so the message itself starts the next turn.
    fn withdraw_stop(&mut self, id: &str) -> bool {
        let Some(index) = self.sent.iter().position(|(sent, _)| sent == id) else {
            return false;
        };
        let (_, response) = self.sent.remove(index);
        if let Some(response) = response {
            let _ = response.send(Err(crate::codex::CodexSteerError::Rejected(
                "A stop order interrupts the turn and starts the next one".into(),
            )));
        }
        true
    }

    async fn prepare(
        &mut self,
        request: crate::codex::CodexSteerRequest,
    ) -> Option<(String, String)> {
        use crate::codex::CodexSteerError;
        match self.authorize(&request).await {
            Ok(id) => {
                if matches!(self.root, SteerRoot::General(_))
                    && request
                        .client_message_id
                        .as_deref()
                        .is_some_and(|requested| requested.starts_with(GENERAL_HUMAN_STEER))
                {
                    self.human_ids.push(id.clone());
                }
                self.sent.push((id.clone(), Some(request.response)));
                Some((id, request.text))
            }
            Err(error) => {
                let _ = request
                    .response
                    .send(Err(CodexSteerError::Rejected(error.to_string())));
                None
            }
        }
    }

    fn validate_outcome(
        &self,
        outcome: &Value,
        results: &[Value],
        accepted: &std::collections::HashSet<String>,
    ) -> Result<()> {
        validate_steer_outcome(
            self.active.harness,
            self.sent.len(),
            |id| self.sent.iter().any(|(sent, _)| sent == id),
            outcome,
            results,
            accepted,
        )
    }

    fn resolve(mut self, outcome: &Value) -> Result<()> {
        use crate::codex::CodexSteerError;
        self.receiver.close();
        while let Ok(request) = self.receiver.try_recv() {
            let _ = request.response.send(Err(CodexSteerError::Rejected(
                "The native turn ended before submission".into(),
            )));
        }
        let not_submitted = |id: &str| {
            outcome["steerSubmitted"]
                .as_array()
                .is_some_and(|submitted| !submitted.iter().any(|value| value == id))
        };
        for (id, response) in self.sent {
            // A general steer with a native receipt was answered there.
            let Some(response) = response else {
                continue;
            };
            let retained = match self.root {
                SteerRoot::Routed(root) => self
                    .app
                    .shared
                    .store
                    .interaction_instruction(&id, root.human_id)?,
                SteerRoot::General(_) => None,
            };
            let result = match retained {
                Some(input) if input.phase == crate::interaction::TransportPhase::Cancelled => {
                    Ok(None)
                }
                Some(input) if input.native_turn.is_some() => Ok(input.native_turn),
                _ if not_submitted(&id) => Err(CodexSteerError::Rejected(
                    "Native worker closed before submission".into(),
                )),
                _ => Err(CodexSteerError::Undetermined(
                    "Native incorporation unconfirmed".into(),
                )),
            };
            let _ = response.send(result);
        }
        Ok(())
    }
}

fn retain_complete_claude_reply(engine: ForegroundEngine, outcome: &mut Value) {
    // The legacy reply is valid on its own and remains useful to older receivers.
    // The bounded extension is only meaningful on authenticated Claude completion.
    let Some(object) = outcome.as_object_mut() else {
        return;
    };
    let complete = object.remove("completeText");
    if engine == ForegroundEngine::Claude
        && object.get("phase").and_then(Value::as_str) == Some("completed")
        && let Some(Value::String(text)) = complete
        && text.len() <= 256 * 1024
        && !text.trim().is_empty()
        && object
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|preview| text.len() > preview.len())
    {
        object.insert("text".into(), Value::String(text));
    }
}

/// Gateway's bound on a native worker's preparation (130 s). Tests shorten
/// it for their own thread only, so a worker can outlive it in real time.
fn native_worker_deadline() -> std::time::Duration {
    #[cfg(test)]
    if let Some(deadline) = NATIVE_WORKER_DEADLINE_FOR_TEST.with(std::cell::Cell::get) {
        return deadline;
    }
    std::time::Duration::from_secs(130)
}

#[cfg(test)]
thread_local! {
    static NATIVE_WORKER_DEADLINE_FOR_TEST: std::cell::Cell<Option<std::time::Duration>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(all(test, unix))]
async fn delegated_claude_worker_turn(worker: &str) -> Result<Value> {
    // Two seconds stand for the 130-second bound; the current-thread test
    // runtime keeps the whole exchange on this thread.
    NATIVE_WORKER_DEADLINE_FOR_TEST
        .with(|deadline| deadline.set(Some(std::time::Duration::from_secs(2))));
    let root = tempfile::tempdir()?;
    let script = root.path().join("worker.py");
    std::fs::write(&script, worker)?;
    let command = vec![
        "/usr/bin/python3".to_owned(),
        "-B".to_owned(),
        script.display().to_string(),
    ];
    let cancel = tokio_util::sync::CancellationToken::new();
    let shutdown = tokio_util::sync::CancellationToken::new();
    let id = uuid::Uuid::now_v7().to_string();
    let session = uuid::Uuid::new_v4().to_string();
    execute_worker(
        &command,
        ForegroundEngine::Claude,
        WorkerTurn {
            id: &id,
            session: &session,
            resume: &[],
            acp_topic: None,
            bounded_acp_resume: None,
            // A delegated session request: neither a paired original nor host access.
            human_original: false,
            native_goal_command: false,
            native_goal_rearm: None,
            routed_human: false,
            routed_host_access: false,
            session_instructions: None,
            standing_identity: None,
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
            text: "Delegated synthetic request",
            attachments: &[],
            body: json!({"text":"Delegated synthetic request"}),
            cancel: &cancel,
            shutdown: &shutdown,
            controller: None,
            steering: None,
            acceptance: None,
            progress: None,
            resident: None,
        },
        |_| Ok(true),
    )
    .await
}

/// The worker commits within the (shortened) preparation bound and then keeps
/// working past it, as a delegated console turn longer than 130 s did.
#[cfg(all(test, unix))]
#[tokio::test]
async fn committed_delegated_claude_turn_outlives_the_preparation_deadline() {
    let outcome = delegated_claude_worker_turn(
        r#"
import json, sys, time
first = json.loads(sys.stdin.readline())
ids = {key: first[key] for key in ("schema", "inputId", "sessionId")}
native = first["freshNativeSessionId"]
assert first["humanOriginal"] is False and "routedHostAccess" not in first
print(json.dumps(dict(ids, type="prepare_submission", nativeSessionId=native, sessionScope="a"*64)), flush=True)
assert json.loads(sys.stdin.readline())["committed"] is True
time.sleep(4.5)
print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="completed", sessionId=native,
                                                         text="Delegated reply."))), flush=True)
"#,
    )
    .await
    .expect("a committed delegated Claude turn keeps its worker past 130 s");
    assert_eq!(outcome["phase"], "completed");
    assert_eq!(outcome["text"], "Delegated reply.");
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn uncommitted_claude_preparation_keeps_its_deadline() {
    let error = delegated_claude_worker_turn(
        r#"
import sys, time
sys.stdin.readline()
time.sleep(5)
"#,
    )
    .await
    .expect_err("preparation stays bounded");
    assert_eq!(error.to_string(), "native worker deadline");
}

#[cfg(test)]
#[test]
fn claude_completed_reply_prefers_the_bounded_complete_text() {
    let full = "🧪ñ".repeat(12000);
    let old = json!({"phase": "completed", "text": "Partial answer."});
    let mut outcome = old.clone();
    outcome["completeText"] = json!(full);
    retain_complete_claude_reply(ForegroundEngine::Claude, &mut outcome);
    assert_eq!(outcome, json!({"phase": "completed", "text": full}));

    let mut oversized = old.clone();
    oversized["completeText"] = json!("x".repeat(256 * 1024 + 1));
    retain_complete_claude_reply(ForegroundEngine::Claude, &mut oversized);
    assert_eq!(oversized, old);

    let mut unrelated = old.clone();
    unrelated["completeText"] = json!(full);
    retain_complete_claude_reply(ForegroundEngine::Qwen, &mut unrelated);
    assert_eq!(unrelated, old);
}

/// The journal receipt of a Muse lean start: the worker replaced the offered
/// native session with a fresh one because the offered session's last model
/// step carried at least the offered threshold, using the offered seed.
fn lean_resume_receipt(
    engine: ForegroundEngine,
    offer: &Value,
    receipt: &Value,
    offered: Option<&str>,
    selected: &str,
) -> Option<Value> {
    let threshold = offer["thresholdTokens"].as_u64()?;
    let tokens = receipt["contextTokens"].as_u64()?;
    let previous = receipt["previousNativeSessionId"].as_str()?;
    (engine == ForegroundEngine::Muse
        && receipt.as_object().is_some_and(|fields| fields.len() == 4)
        && offered == Some(previous)
        && previous != selected
        && receipt["thresholdTokens"].as_u64() == Some(threshold)
        && tokens >= threshold
        && receipt["seedSha256"].as_str().is_some()
        && receipt["seedSha256"] == offer["seed"]["sha256"])
        .then(|| {
            json!({"previous_native_session":previous,"context_tokens":tokens,
                "threshold_tokens":threshold,"seed_sha256":receipt["seedSha256"]})
        })
}

#[cfg(test)]
#[test]
fn lean_resume_receipt_matches_only_the_offer() {
    let old = "018f0000-0000-7000-8000-00000000a001";
    let new = "018f0000-0000-7000-8000-00000000b002";
    let offer = json!({"thresholdTokens":120000,"seed":{"sha256":"a".repeat(64),"text":"x"}});
    let receipt = json!({"previousNativeSessionId":old,"contextTokens":200044,
        "thresholdTokens":120000,"seedSha256":"a".repeat(64)});
    let accepted =
        lean_resume_receipt(ForegroundEngine::Muse, &offer, &receipt, Some(old), new).unwrap();
    assert_eq!(accepted["previous_native_session"], old);
    assert_eq!(accepted["context_tokens"], 200044);
    for (changed, offered, selected) in [
        (json!({"contextTokens":1000}), Some(old), new),
        (json!({"seedSha256":"b".repeat(64)}), Some(old), new),
        (json!({"thresholdTokens":1024}), Some(old), new),
        (json!({}), Some(new), new),
        (json!({}), Some(old), old),
        (json!({"extra":true}), Some(old), new),
    ] {
        let mut tampered = receipt.clone();
        for (key, value) in changed.as_object().unwrap() {
            tampered[key] = value.clone();
        }
        assert!(
            lean_resume_receipt(ForegroundEngine::Muse, &offer, &tampered, offered, selected)
                .is_none()
        );
    }
    assert!(
        lean_resume_receipt(ForegroundEngine::Qwen, &offer, &receipt, Some(old), new).is_none()
    );
}

/// A Muse reply counts only when the worker read the selected identity back
/// from Muse's durable record of the run's system prompt append.
fn muse_identity_read_back(
    engine: ForegroundEngine,
    expected: Option<&str>,
    outcome: &Value,
) -> bool {
    engine != ForegroundEngine::Muse
        || !matches!(
            outcome["phase"].as_str(),
            Some("completed" | "subscription_limited")
        )
        || outcome["standingIdentitySha256"].as_str() == expected
}

#[cfg(test)]
#[test]
fn muse_replies_require_the_selected_identity_readback() {
    let digest = "a".repeat(64);
    let read = json!({"phase": "completed", "standingIdentitySha256": digest});
    let missing = json!({"phase": "completed"});
    assert!(muse_identity_read_back(
        ForegroundEngine::Muse,
        Some(&digest),
        &read
    ));
    assert!(!muse_identity_read_back(
        ForegroundEngine::Muse,
        Some(&digest),
        &missing
    ));
    assert!(!muse_identity_read_back(
        ForegroundEngine::Muse,
        None,
        &read
    ));
    assert!(muse_identity_read_back(
        ForegroundEngine::Muse,
        None,
        &missing
    ));
    assert!(muse_identity_read_back(
        ForegroundEngine::Muse,
        Some(&digest),
        &json!({"phase": "uncertain"})
    ));
    assert!(muse_identity_read_back(
        ForegroundEngine::Claude,
        Some(&digest),
        &missing
    ));
}

#[cfg(unix)]
fn claude_loop_guard_stop(engine: ForegroundEngine, outcome: &Value) -> bool {
    engine == ForegroundEngine::Claude && outcome["reason"] == "console_loop_guard_stopped"
}

#[cfg(all(test, unix))]
#[test]
fn a_claude_loop_guard_stop_closes_the_turn_as_an_interrupt() {
    let native = "0a767c53-7740-4b98-8bab-f00b473602bb";
    let stopped = json!({"phase":"interrupted","sessionId":native,"cancelled":[],
        "reason":"console_loop_guard_stopped"});
    let matches = |engine, interrupt_sent, outcome: &Value| {
        submitted_worker_outcome_matches(engine, Some(native), None, interrupt_sent, false, outcome)
    };
    assert!(matches(ForegroundEngine::Claude, false, &stopped));
    // Without the guard's reason an interrupt Gateway never sent stays unconfirmed.
    let mut other = stopped.clone();
    other["reason"] = json!("console_exited");
    assert!(!matches(ForegroundEngine::Claude, false, &other));
    other.as_object_mut().unwrap().remove("reason");
    assert!(!matches(ForegroundEngine::Claude, false, &other));
    assert!(matches(ForegroundEngine::Claude, true, &other));
    // Another session, a missing receipt or another engine never qualifies.
    let mut elsewhere = stopped.clone();
    elsewhere["sessionId"] = json!("other");
    assert!(!matches(ForegroundEngine::Claude, false, &elsewhere));
    let mut unreceipted = stopped.clone();
    unreceipted.as_object_mut().unwrap().remove("cancelled");
    assert!(!matches(ForegroundEngine::Claude, false, &unreceipted));
    assert!(!matches(ForegroundEngine::Qwen, false, &stopped));
}

fn submitted_worker_outcome_matches(
    engine: ForegroundEngine,
    native: Option<&str>,
    muse_command: Option<&str>,
    interrupt_sent: bool,
    acp_topic: bool,
    outcome: &Value,
) -> bool {
    if native.is_none()
        || outcome["sessionId"].as_str() != native
        || (engine == ForegroundEngine::Muse
            && (muse_command.is_none() || outcome["commandId"].as_str() != muse_command))
    {
        return false;
    }
    match outcome["phase"].as_str() {
        Some("completed") => {
            (outcome.get("cancelled").is_none()
                || (interrupt_sent
                    && engine == ForegroundEngine::Claude
                    && outcome["cancelled"].is_array()))
                && outcome["text"]
                    .as_str()
                    .is_some_and(|text| !text.trim().is_empty() && text.len() <= 65536)
        }
        Some("uncertain") => true,
        Some("subscription_limited") => {
            outcome["limit"].is_object()
                && match engine {
                    ForegroundEngine::Claude => {
                        outcome["workObserved"].is_boolean()
                            && outcome["terminalObserved"].is_boolean()
                    }
                    // An ACP session/prompt refusal: the terminal is observed,
                    // and work is either seen or not reported, never denied.
                    ForegroundEngine::Qwen => {
                        outcome["terminalObserved"] == true
                            && (outcome["workObserved"].is_null()
                                || outcome["workObserved"] == true)
                    }
                    // agy denies work only for a prompt that carried no native
                    // activity at all, bound for one continuation and with no
                    // submitted correction.
                    ForegroundEngine::Antigravity => {
                        outcome["terminalObserved"] == true
                            && (outcome["workObserved"].is_null()
                                || outcome["workObserved"] == true
                                || (outcome["workObserved"] == false
                                    && outcome["quotaResumeBound"] == true
                                    && outcome["steerSubmitted"]
                                        .as_array()
                                        .is_some_and(Vec::is_empty)))
                    }
                    ForegroundEngine::Muse => {
                        outcome["terminalObserved"] == true
                            && !outcome["nativeTurn"]
                                .as_str()
                                .unwrap_or_default()
                                .is_empty()
                            && (outcome["workObserved"].is_null()
                                || outcome["workObserved"] == true
                                // A refusal before work must be bound for
                                // resumption with no submitted correction.
                                || (outcome["workObserved"] == false
                                    && outcome["quotaResumeBound"] == true
                                    && outcome["steerSubmitted"]
                                        .as_array()
                                        .is_some_and(Vec::is_empty)))
                    }
                    _ => false,
                }
        }
        // The loop guard's own stop (PostToolUse continue:false) ends a Claude
        // console turn without a Stop hook: the worker closes it from the
        // guard's record, as an interrupt Gateway did not send.
        Some("interrupted") if interrupt_sent || claude_loop_guard_stop(engine, outcome) => {
            match engine {
                ForegroundEngine::Claude => outcome["cancelled"].is_array(),
                ForegroundEngine::Muse => false,
                ForegroundEngine::Antigravity | ForegroundEngine::Goose => {
                    acp_topic && outcome.get("cancelled").is_none()
                }
                ForegroundEngine::Qwen | ForegroundEngine::MiniMax => {
                    outcome.get("cancelled").is_none()
                }
            }
        }
        _ => false,
    }
}

#[cfg(all(test, unix))]
#[test]
fn antigravity_quota_refusal_is_a_submitted_outcome_like_qwen() {
    let native = "0a767c53-7740-4b98-8bab-f00b473602bb";
    let limited = |extra: Value| {
        let mut outcome = json!({"phase":"subscription_limited","sessionId":native,
            "terminalObserved":true,"limit":{"window":"provider_tier"}});
        outcome
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        outcome
    };
    for engine in [ForegroundEngine::Antigravity, ForegroundEngine::Qwen] {
        let matches = |outcome: &Value| {
            submitted_worker_outcome_matches(engine, Some(native), None, false, true, outcome)
        };
        assert!(matches(&limited(json!({}))), "{}", engine.name());
        assert!(
            matches(&limited(json!({"workObserved":true}))),
            "{}",
            engine.name()
        );
        // Neither a denied work observation nor an unobserved terminal,
        // another session or a missing limit qualifies.
        assert!(
            !matches(&limited(json!({"workObserved":false}))),
            "{}",
            engine.name()
        );
        assert!(
            !matches(&limited(json!({"terminalObserved":false}))),
            "{}",
            engine.name()
        );
        assert!(
            !matches(&limited(json!({"sessionId":"other"}))),
            "{}",
            engine.name()
        );
        assert!(
            !matches(&limited(json!({"limit":null}))),
            "{}",
            engine.name()
        );
        // A refusal before work counts only for agy, bound for one
        // continuation and with no submitted correction.
        let bound = limited(json!({"workObserved":false,"quotaResumeBound":true,
            "steerSubmitted":[]}));
        assert_eq!(
            matches(&bound),
            engine == ForegroundEngine::Antigravity,
            "{}",
            engine.name()
        );
        assert!(
            !matches(&limited(
                json!({"workObserved":false,"quotaResumeBound":true,
                "steerSubmitted":["x"]})
            )),
            "{}",
            engine.name()
        );
        assert!(
            !matches(&limited(
                json!({"workObserved":false,"quotaResumeBound":true})
            )),
            "{}",
            engine.name()
        );
    }
    assert!(!submitted_worker_outcome_matches(
        ForegroundEngine::Goose,
        Some(native),
        None,
        false,
        true,
        &limited(json!({}))
    ));
}

fn publish_live_claude_correction(
    app: &super::App,
    root: &crate::interaction::Instruction,
    local: i64,
    frame: &Value,
    accepted: &std::collections::HashSet<String>,
) -> Result<()> {
    let id = frame["id"]
        .as_str()
        .filter(|id| accepted.contains(*id))
        .context("Live answer lacks an accepted correction")?;
    let reply = frame["replyId"]
        .as_str()
        .context("Live answer lacks its native reply ID")?;
    let text = frame["text"]
        .as_str()
        .filter(|text| !text.trim().is_empty() && text.len() <= 65536)
        .context("Live correction answer has invalid text")?;
    anyhow::ensure!(
        frame.as_object().is_some_and(|object| object.len() == 7),
        "Invalid live correction reply"
    );
    let deliveries = app.shared.store.record_live_claude_correction(
        root,
        local,
        uuid::Uuid::parse_str(id)?,
        uuid::Uuid::parse_str(reply)?,
        text,
    )?;
    super::routing::publish_results(app, root.human_id, deliveries);
    Ok(())
}

fn validate_steer_outcome(
    harness: Harness,
    sent_count: usize,
    sent: impl Fn(&str) -> bool,
    outcome: &Value,
    results: &[Value],
    accepted: &std::collections::HashSet<String>,
) -> Result<()> {
    if outcome.get("cancelled").is_none()
        && outcome["phase"] != "interrupted"
        && sent_count == 0
        && results.is_empty()
        && outcome["steerSubmitted"].is_null()
    {
        return Ok(());
    }
    let submitted = outcome["steerSubmitted"]
        .as_array()
        .context("Native correction accounting missing")?;
    let mut submitted_ids = std::collections::HashSet::new();
    for id in submitted {
        let id = id.as_str().context("Invalid native correction ID")?;
        anyhow::ensure!(
            sent(id) && submitted_ids.insert(id),
            "Unknown or duplicate native correction"
        );
    }
    if harness == Harness::Claude
        && (outcome.get("cancelled").is_some() || outcome["phase"] == "interrupted")
    {
        let cancelled = outcome["cancelled"]
            .as_array()
            .context("Claude interrupt receipt missing")?;
        let cancelled_ids = cancelled
            .iter()
            .filter_map(Value::as_str)
            .collect::<std::collections::HashSet<_>>();
        anyhow::ensure!(
            cancelled.len() == cancelled_ids.len()
                && cancelled_ids.is_subset(&submitted_ids)
                && cancelled_ids.iter().all(|id| !accepted.contains(*id))
                && submitted_ids
                    .difference(&cancelled_ids)
                    .all(|id| accepted.contains(*id))
                && results.is_empty(),
            "Claude interrupt receipt differs from the submitted corrections"
        );
    }
    let mut covered = std::collections::HashSet::new();
    for (index, result) in results.iter().enumerate() {
        anyhow::ensure!(
            outcome["phase"] == "completed" && (!result["text"].is_null() || index == 0),
            "Native correction result has no matching root outcome"
        );
        for id in result["ids"]
            .as_array()
            .context("Native correction result is missing IDs")?
        {
            let id = id.as_str().context("Invalid native correction result ID")?;
            anyhow::ensure!(
                submitted_ids.contains(id) && covered.insert(id),
                "Native correction result included an unsubmitted or duplicate ID"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn claude_confirmed_interrupt_keeps_an_already_accepted_correction() {
    let outcome = json!({"phase":"interrupted","cancelled":[],"steerSubmitted":["accepted"]});
    let known = ["accepted".to_owned()].into_iter().collect();
    assert!(
        validate_steer_outcome(
            Harness::Claude,
            1,
            |id| id == "accepted",
            &outcome,
            &[],
            &known
        )
        .is_ok()
    );
    assert!(
        validate_steer_outcome(
            Harness::Claude,
            1,
            |id| id == "accepted",
            &outcome,
            &[],
            &Default::default()
        )
        .is_err()
    );
    let falsely_cancelled =
        json!({"phase":"interrupted","cancelled":["accepted"],"steerSubmitted":["accepted"]});
    assert!(
        validate_steer_outcome(
            Harness::Claude,
            1,
            |id| id == "accepted",
            &falsely_cancelled,
            &[],
            &known
        )
        .is_err()
    );
}

#[cfg(not(unix))]
pub(in crate::app) async fn execute_worker(
    _command: &[String],
    _engine: ForegroundEngine,
    _turn: WorkerTurn<'_, '_>,
    _commit: impl FnOnce(Value) -> Result<bool>,
) -> Result<Value> {
    anyhow::bail!("native worker requires Unix process groups")
}

pub(super) async fn run_portable_turn(
    app: &super::App,
    request: &crate::models::TurnRequest,
    input: &crate::store::ConversationInput,
    slot: super::stop_orders::CancelSlot,
) -> Result<()> {
    use crate::{execution::Harness, interaction::MatrixDestination, store::MatrixAuthor};
    let target = input
        .portable
        .as_ref()
        .context("Portable destination missing")?;
    let cfg = super::routing::profile(&app.shared)?;
    let engine = match target.harness {
        Harness::Claude => ForegroundEngine::Claude,
        _ => anyhow::bail!("Selected native writer is unavailable"),
    };
    let config = cfg
        .claude_foreground
        .as_ref()
        .filter(|candidate| {
            candidate.interaction_direct && candidate.transport.source == target.body
        })
        .context("Retained Claude execution binding changed")?;
    let MatrixDestination::Body {
        being_ref,
        embodiment_id,
    } = &target.body
    else {
        anyhow::bail!("Portable execution requires an authenticated body");
    };
    let source = MatrixAuthor {
        being_ref: being_ref.clone(),
        embodiment_id: embodiment_id.clone(),
    };
    let store = &app.shared.store;
    let cancel = app.shared.shutdown.child_token();
    let stop = super::stop_orders::TurnStop::new(cancel.clone());
    *slot.lock().expect("cancel mutex poisoned") = Some(stop.clone());
    // A Claude-served general's running turn takes the paired human's later
    // originals and attributed returns when its worker offers steering.
    let general_session = match cfg.general_claude(request.session_key) {
        Some(_) => store.get_session(request.session_key)?,
        None => None,
    };
    let local = store.begin_portable_turn(input, request)?;
    stop.bind(store, local);
    let mut steering = general_session.as_ref().map(|session| {
        WorkerSteering::general(
            app,
            request.session_key,
            input.human,
            session.id,
            session.cwd.as_path(),
            local,
        )
    });
    let observed = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(anyhow::anyhow!("Portable worker cancelled")),
        observed = super::matrix::foreground_turn_body(store, &config.transport, &source) => observed,
    };
    let outcome = async {
        let body = observed?;
        let resume = store.prior_portable_session(input, local, &body)?;
        if store
            .topic_native_predecessor(local)?
            .is_some_and(|previous| {
                resume
                    .as_ref()
                    .is_none_or(|candidate| candidate.session_id != previous)
            })
        {
            return Ok(
                json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"}),
            );
        }

        let standing_identity = match &app.shared.config.identity_prompt {
            Some(identity) => match store.get_session(request.session_key)? {
                Some(session) => identity.for_claude(Some(session.id), &body)?,
                None => None,
            },
            None => None,
        };
        let (portable_selection, activation) =
            super::model_selection::turn_selection(&app.shared, engine, config, input.session)?;
        let model_activation = activation.as_ref().map(|snapshot| {
            (
                snapshot,
                !(input.paired_actor
                    && input.voice.is_none()
                    && request.attachments.is_empty()
                    && crate::interaction::native_claude_goal_control(&input.text)),
            )
        });
        // A transcribed clip or an original with attachments is never a
        // native goal command, as in routed Claude topics.
        let native_goal_command = input.paired_actor
            && input.voice.is_none()
            && request.attachments.is_empty()
            && crate::interaction::native_claude_goal(&input.text);
        let runtime_context = if input.paired_actor && !native_goal_command {
            super::session_requests::hold_runtime_context(store, input.human, request.session_key)?
        } else {
            None
        };
        let transcribed = portable_transcription_prompt(input);
        // The human's text with the client surface line ("From: Telegram"),
        // as every other harness prompt carries it (#1379).
        let original = input.portable_prompt();
        let current = transcribed.as_deref().unwrap_or(&original);
        // Device-reported context (reply reference, playback) the human's
        // client captured with this original, beside the text.
        let device = (!native_goal_command)
            .then(|| input.portable_context())
            .flatten();
        let prompt = portable_prompt_with_context(
            runtime_context.as_deref(),
            device.as_deref(),
            current,
        )
        .or(transcribed.clone());
        if device.is_some()
            && !prompt
                .as_deref()
                .is_some_and(|p| p.contains("[Device-reported"))
        {
            tracing::warn!(input_id = %input.id, "Device-reported context left out of an oversized portable turn");
        }
        // A Claude-served general names its topic and workspace, so a console
        // keeps one native session for it, shared with its deliveries.
        let general = match cfg.general_claude(request.session_key) {
            Some(_) => store.get_session(request.session_key)?.and_then(|session| {
                general_topic(config, &session).map(|topic| (topic, session.cwd))
            }),
            None => None,
        };
        // While Claude stands in for an exhausted Codex general, work turns
        // carry the fallback's continuity block until one that carried it
        // completes (docs/provider-fallback.md#the-general-conversation).
        let continuity = if cfg.general_claude(request.session_key).is_some()
            && !native_goal_command
            && !input.text.trim_start().starts_with('/')
        {
            store.pending_continuity_seed(request.session_key, input.session)?
        } else {
            None
        };
        let continuity_start = continuity
            .as_ref()
            .map(crate::store::ContinuitySeed::start_value);
        execute_worker(
            &config.worker_command,
            engine,
            WorkerTurn {
                id: &input.id,
                session: &input.id,
                resume: resume.as_slice(),
                acp_topic: None,
                bounded_acp_resume: None,
                human_original: true,
                native_goal_command,
                native_goal_rearm: None,
                routed_human: false,
                routed_host_access: false,
                session_instructions: None,
                standing_identity: standing_identity.as_ref(),
                workspace: general.as_ref().map(|(_, cwd)| cwd.as_path()),
                topic_id: general.as_ref().map(|(topic, _)| *topic),
                selection: portable_selection.as_ref(),
                selected_profile: None,
                output_directory: None,
                history_seed: None,
                continuity_seed: continuity_start.as_ref(),
                continuity_history: continuity.as_ref().is_some_and(|s| s.history),
                interruption: None,
                project_checkpoint: None,
                project_checkpoint_required: false,
                relocation: None,
                text: prompt.as_deref().unwrap_or(&original),
                attachments: &request.attachments,
                body: body.clone(),
                cancel: &cancel,
                shutdown: &app.shared.shutdown,
                steering: steering.as_mut(),
                // As in a routed Claude topic: the paired human's original
                // records its native receipt, and its live preview goes to the
                // general's Telegram topic when the general is projected there.
                acceptance: (general_session.is_some() && input.paired_actor).then_some(
                    WorkerAcceptance {
                        shared: &app.shared,
                        input: AcceptanceInput::General(input),
                        local_turn: local,
                        require_work: true,
                    },
                ),
                progress: (general_session.is_some()
                    && general_live_progress(
                        &app.shared.config.telegram,
                        &cfg,
                        request.session_key,
                        input.paired_actor,
                    ))
                .then(|| WorkerProgress::telegram(&app.shared, request.session_key, local)),
                resident: None,
                controller: (cfg.entry() == request.session_key && cfg.human_id == input.human)
                    .then_some(WorkerController {
                        app,
                        key: request.session_key,
                        human: input.human,
                        local_turn: local,
                        routed: false,
                    }),
            },
            |prepared| {
                if cancel.is_cancelled() {
                    return Ok(false);
                }
                if let Some(seed) = &continuity {
                    store.continuity_seed_carried(seed, local, &input.id)?;
                }
                store.expose_portable_turn(input, local, &body, &prepared, model_activation)
            },
        )
        .await
    }
    .await;
    let outcome = outcome.unwrap_or_else(|error| {
        tracing::warn!(local_turn=local, cause=%error, "Portable turn failed inside Gateway");
        crate::interaction::delivery_failure::outcome("portable_turn", &error)
    });
    if let Some(steering) = steering
        && let Err(error) = steering.finish_general(&outcome)
    {
        tracing::warn!(%error, "General steers retained without a settled receipt");
    }
    log_topic_continuation_failure(local, engine, &outcome);
    let deliveries = store.finish_portable_turn(input, local, &outcome)?;
    super::topic_publications::wake(app.shared.clone(), input.entry);
    super::routing::publish_results(app, input.human, deliveries);
    Ok(())
}

/// Live progress of a Claude-served general's original: the routed Claude
/// gate (the paired human's direct original, a private Telegram chat, Telegram
/// drafts enabled), and only while the general is projected to Telegram, where
/// its reply is echoed after the preview. An app-only general shows none.
pub(super) fn general_live_progress(
    telegram: &crate::config::TelegramConfig,
    cfg: &crate::interaction::InteractionConfig,
    key: crate::models::SessionKey,
    paired: bool,
) -> bool {
    paired
        && key.chat_id > 0
        && cfg.telegram_entry_projection
        && cfg.entry() == key
        && telegram.enabled
        && telegram.use_message_drafts
}

/// The worker text of a portable turn: optional runtime context, optional
/// device-reported context, then one `[Current input]` section. Over the
/// 16 KiB bound the device context is dropped first, then the runtime
/// context; None means the bare current input.
fn portable_prompt_with_context(
    runtime: Option<&str>,
    device: Option<&str>,
    current: &str,
) -> Option<String> {
    const BOUND: usize = 16 * 1024;
    let compose = |parts: &[Option<&str>]| {
        let mut sections: Vec<&str> = parts.iter().flatten().copied().collect();
        if sections.is_empty() {
            return None;
        }
        let input = format!("[Current input]\n{current}");
        sections.push(&input);
        Some(sections.join("\n\n")).filter(|body| body.len() <= BOUND)
    };
    compose(&[runtime, device])
        .or_else(|| device.and(compose(&[runtime])))
        .or_else(|| runtime.and(compose(&[device])))
}

#[test]
fn portable_prompt_has_one_current_input_and_drops_device_context_first() {
    let both = portable_prompt_with_context(Some("R"), Some("D"), "hola").unwrap();
    assert_eq!(both, "R\n\nD\n\n[Current input]\nhola");
    assert_eq!(both.matches("[Current input]").count(), 1);
    let big = "x".repeat(17 * 1024);
    let kept = portable_prompt_with_context(Some("R"), Some(&big), "hola").unwrap();
    assert_eq!(kept, "R\n\n[Current input]\nhola");
    let device_only = portable_prompt_with_context(Some(&big), Some("D"), "hola").unwrap();
    assert_eq!(device_only, "D\n\n[Current input]\nhola");
    assert_eq!(portable_prompt_with_context(None, None, "hola"), None);
}

/// A committed voice transcript reaches Claude with the same machine
/// transcription attribution as a routed Claude topic's clip.
pub(super) fn portable_transcription_prompt(
    input: &crate::store::ConversationInput,
) -> Option<String> {
    let proof = input.voice.as_ref()?.transcription.as_ref()?;
    let origin = if proof.telegram_file_id.is_some() {
        "Telegram voice clip"
    } else {
        "Conversation voice capture"
    };
    Some(crate::client_surface::after_header(
        input.client_surface(),
        &format!(
            "[Machine transcription of the human's clip]\nSource: {origin}\nAudio SHA-256: {}\nUse capture order. Spoken slash commands are ordinary speech.\n\n{}",
            proof.audio_sha256, input.text,
        ),
    ))
}

fn missing_resume_scope(outcome: &Value) -> Option<&str> {
    if outcome["phase"] == "not_submitted"
        && outcome["reason"] == "claude_resume_session_missing"
        // execute_worker adds this only after matching the selected session and
        // scope, verifying worker exit, and confirming no committed submission.
        && outcome["resumeUnavailableBody"].is_object()
    {
        outcome["resumeUnavailable"]["scope"].as_str()
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn claude_writer_recovery_source(author: Option<&Value>, human: i64) -> bool {
    author.is_none_or(|author| {
        // One a conversation of the new engine asked on its own names no
        // human; its source, read under `human`, says whose topic it is.
        author["kind"] == "session_request"
            && (author["authorized_human"].as_i64() == Some(human)
                || (author["asked_by"].is_object() && author.get("authorized_human").is_none()))
    })
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn claude_writer_recovery_accepts_an_owned_handoff_not_a_return() {
    assert!(claude_writer_recovery_source(None, 100));
    let handoff = json!({"kind":"session_request","authorized_human":100});
    assert!(claude_writer_recovery_source(Some(&handoff), 100));
    assert!(!claude_writer_recovery_source(Some(&handoff), 101));
    let own =
        json!({"kind":"session_request","asked_by":{"conversation":"100:20"},"on_behalf_of":null});
    assert!(claude_writer_recovery_source(Some(&own), 100));
    let returned = json!({"kind":"session_result","authorized_human":100});
    assert!(!claude_writer_recovery_source(Some(&returned), 100));
}

#[cfg(test)]
#[test]
fn claude_missing_session_requires_attested_unsent_evidence() {
    let missing = json!({
        "phase": "not_submitted",
        "reason": "claude_resume_session_missing",
        "resumeUnavailable": {"sessionId": "selected", "scope": "selected-scope"},
        "resumeUnavailableBody": {"beingRef": "authenticated"},
    });
    assert_eq!(missing_resume_scope(&missing), Some("selected-scope"));
    let mut uncertain = missing.clone();
    uncertain["phase"] = json!("uncertain");
    assert_eq!(missing_resume_scope(&uncertain), None);
    uncertain = missing;
    uncertain
        .as_object_mut()
        .unwrap()
        .remove("resumeUnavailableBody");
    assert_eq!(missing_resume_scope(&uncertain), None);
}

#[cfg(target_os = "linux")]
pub(super) async fn recover_unreleased_claude_console(
    app: &super::App,
    human: i64,
    id: &str,
    draft_only: bool,
) -> Result<Value> {
    let store = &app.shared.store;
    let cfg = super::routing::profile(&app.shared)?;
    anyhow::ensure!(cfg.human_id == human, "Console recovery requires its owner");
    let input = store
        .interaction_instruction(id, human)?
        .context("Retained input missing")?;
    let local = input.local_turn.context("Retained turn missing")?;
    let native = input
        .native_thread
        .as_deref()
        .context("Retained session missing")?;
    let (engine, worker) = super::routing::portable_topic(&app.shared, input.target)
        .context("Console topic route changed")?;
    anyhow::ensure!(
        engine == ForegroundEngine::Claude
            && input
                .target_execution
                .as_ref()
                .and_then(|execution| execution.body.as_ref())
                == Some(&worker.transport.source),
        "Console topic or body binding changed"
    );
    let (attempt, _) = store.claude_console_recovery_binding(&input, local)?;
    let config = worker
        .resident_worker
        .as_ref()
        .context("Resident console is unavailable")?;
    if draft_only {
        resident::verify_console_draft_not_submitted(config, attempt, id, native)?;
    } else {
        resident::verify_unreleased_console_original(config, attempt, id, native)?;
    }
    store.reconcile_unreleased_claude_console(&input, local, attempt, draft_only)?;
    if draft_only {
        return Ok(json!({"instruction":id,"phase":"retained_unsent","previous_attempt":attempt}));
    }
    let (recovered, phase) = super::routing::recover_retained_telegram(app, human, id).await?;
    Ok(json!({"recovered":recovered,"phase":phase,"previous_attempt":attempt}))
}

#[cfg(target_os = "linux")]
/// A paired human original or admitted handoff can repair a retired Claude writer boundary. The
/// proof never resubmits the old root or decides its outcome: the older
/// effect stays uncertain and only the session's resume fence is released.
#[cfg(target_os = "linux")]
pub(super) async fn repair_claude_writer_boundary(
    app: &super::App,
    resident: &crate::interaction::ResidentWorkerConfig,
    session: i64,
    human: i64,
) -> Option<&'static str> {
    let store = &app.shared.store;
    let (root, attempt, native, scope, accepted) = store
        .pending_claude_resume_boundary(session, human)
        .ok()
        .flatten()?;
    if reconcile_retired_handoff(app, human, &root).await {
        return Some("--console-input-receipt");
    }
    let exact = if accepted {
        resident::verify_unconfirmed_claude_goal(resident, attempt, &root, &native, &scope)
            .is_ok_and(|deadline| deadline)
            .then_some("--console-goal-boundary")
    } else {
        resident::verify_aborted_claude_collector(resident, attempt, &root, &native, &scope)
            .is_ok()
            .then_some("--aborted-collector-boundary")
    };
    let boundary = match exact {
        Some(boundary) => boundary,
        None if resident::verify_terminated_claude_writer(
            resident, attempt, &root, &native, &scope, accepted,
        )
        .is_ok()
            && resident::writer_unit_gone(resident, attempt).await =>
        {
            "--terminated-writer-boundary"
        }
        None => return None,
    };
    match recover_claude_console(app, human, &root, boundary).await {
        Ok(_) => Some(boundary),
        Err(error) => {
            tracing::debug!(%error, "Claude writer boundary still requires recovery");
            None
        }
    }
}

#[cfg(target_os = "linux")]
async fn reconcile_retired_handoff(app: &super::App, human: i64, id: &str) -> bool {
    if !app
        .shared
        .store
        .interaction_author(id, human)
        .is_ok_and(|author| {
            author.is_some_and(|value| {
                value["kind"] == "session_request" && value["claude_goal"] != true
            })
        })
    {
        return false;
    }
    for flag in ["--console-terminal-receipt", "--console-input-receipt"] {
        if recover_claude_console(app, human, id, flag).await.is_ok() {
            return true;
        }
    }
    false
}

pub(super) async fn recover_claude_console(
    app: &super::App,
    human: i64,
    id: &str,
    receipt_flag: &str,
) -> Result<Value> {
    use crate::{interaction::MatrixDestination, store::MatrixAuthor};
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    let store = &app.shared.store;
    let cfg = super::routing::profile(&app.shared)?;
    anyhow::ensure!(cfg.human_id == human, "Console recovery requires its owner");
    let input = store
        .interaction_instruction(id, human)?
        .context("Retained input missing")?;
    let local = input.local_turn.context("Retained console turn missing")?;
    let native = input
        .native_thread
        .as_deref()
        .context("Retained console session missing")?;
    let session = store
        .get_session(input.target)?
        .context("Console topic missing")?;
    let (engine, worker) = super::routing::portable_topic(&app.shared, input.target)
        .context("Console topic route changed")?;
    anyhow::ensure!(
        engine == ForegroundEngine::Claude
            && session.id == input.target_session
            && input
                .target_execution
                .as_ref()
                .and_then(|binding| binding.body.as_ref())
                == Some(&worker.transport.source),
        "Console topic or body binding changed"
    );
    let (attempt, body) = store.claude_console_recovery_binding(&input, local)?;
    let MatrixDestination::Body {
        being_ref,
        embodiment_id,
    } = &worker.transport.source
    else {
        anyhow::bail!("Console recovery requires a signed body");
    };
    let (_, observed_body) = super::matrix::authenticate_foreground_body(
        &worker.transport,
        &MatrixAuthor {
            being_ref: being_ref.clone(),
            embodiment_id: embodiment_id.clone(),
        },
    )
    .await?;
    anyhow::ensure!(body == observed_body, "Console body changed");
    let resident = worker
        .resident_worker
        .as_ref()
        .context("Resident console is unavailable")?;
    if receipt_flag == "--closed-resident-outcome" {
        let outcome = resident::completed_console_outcome(resident, attempt, id, native)?;
        let deliveries =
            store.finish_closed_resident_console(&input, local, &outcome, cfg.entry())?;
        super::topic_publications::wake(app.shared.clone(), input.target);
        super::routing::publish_results(app, human, deliveries);
        let _ = resident::release_settled(resident, id, &outcome).await;
        return Ok(
            json!({"instruction":id,"local_turn":local,"phase":"accepted","native_session":native}),
        );
    }
    if receipt_flag == "--terminated-writer-boundary" {
        let scope = store.claude_sdk_abort_scope(&input, local, native)?;
        let accepted = input.native_input_accepted;
        resident::verify_terminated_claude_writer(resident, attempt, id, native, &scope, accepted)?;
        anyhow::ensure!(
            resident::writer_unit_gone(resident, attempt).await,
            "The retired Claude writer's service is still present"
        );
        store.reconcile_retired_claude(
            &input,
            local,
            attempt,
            native,
            &scope,
            if accepted {
                "native_claude_sdk_abort_observed"
            } else {
                "native_claude_collector_abort_boundary"
            },
        )?;
        return Ok(
            json!({"instruction":id,"local_turn":local,"phase":"uncertain",
            "native_session":native,"reply":"unconfirmed","resume_fence":"reconciled",
            "proof":"terminated_writer"}),
        );
    }
    if receipt_flag == "--aborted-collector-boundary" {
        let scope = store.claude_sdk_abort_scope(&input, local, native)?;
        resident::verify_aborted_claude_collector(resident, attempt, id, native, &scope)?;
        store.reconcile_retired_claude(
            &input,
            local,
            attempt,
            native,
            &scope,
            "native_claude_collector_abort_boundary",
        )?;
        return Ok(
            json!({"instruction":id,"local_turn":local,"phase":"uncertain",
            "native_session":native,"reply":"unconfirmed","resume_fence":"reconciled"}),
        );
    }
    if receipt_flag == "--console-goal-boundary" {
        let scope = store.claude_sdk_abort_scope(&input, local, native)?;
        let require_later_status =
            resident::verify_unconfirmed_claude_goal(resident, attempt, id, native, &scope)?;
        store.reconcile_unconfirmed_claude_goal(
            &input,
            local,
            attempt,
            native,
            &scope,
            require_later_status,
        )?;
        return Ok(
            json!({"instruction":id,"local_turn":local,"phase":"uncertain",
            "native_session":native,"goal":"unconfirmed","resume_fence":"reconciled"}),
        );
    }
    if receipt_flag == "--console-interrupt-receipt" {
        let steers = resident::verify_interrupted_console(resident, attempt, id, native)?;
        store.reconcile_interrupted_claude_console(
            &input,
            local,
            attempt,
            native,
            &steers.accepted,
            &steers.uncertain,
            steers.stop,
        )?;
        return Ok(
            json!({"instruction":id,"local_turn":local,"phase":"cancelled",
            "native_session":native,"reply":"unconfirmed","resume_fence":"reconciled"}),
        );
    }
    if receipt_flag == "--console-quota-receipt" {
        let scope = store.claude_sdk_abort_scope(&input, local, native)?;
        resident::verify_claude_sdk_quota_terminal(resident, attempt, id, native, &scope)?;
        store.reconcile_retired_claude(
            &input,
            local,
            attempt,
            native,
            &scope,
            "native_claude_quota_resume_observed",
        )?;
        return Ok(
            json!({"instruction":id,"local_turn":local,"phase":"uncertain",
            "native_session":native,"reply":"unconfirmed","resume_fence":"reconciled"}),
        );
    }
    let sdk_quota = receipt_flag == "--sdk-quota-receipt";
    let sdk_receipt = sdk_quota || receipt_flag == "--sdk-topic-receipt";
    let correction = receipt_flag == "--console-correction-receipt";
    let unanswered = receipt_flag == "--console-unanswered-receipt";
    let root = if unanswered || correction {
        let root = store
            .bot_state_value(&format!("execution_root:{local}"))?
            .context("Retained native root missing")?;
        let root: String = serde_json::from_str(&root)?;
        if correction {
            resident::verify_late_command_correction(resident, attempt, &root, id, native)?;
        } else {
            resident::verify_unanswered_console_correction(resident, attempt, &root, id, native)?;
        }
        Some(root)
    } else if sdk_receipt {
        None
    } else {
        let aborted = resident::verify_console_receipt_boundary(resident, attempt, id, native)?;
        anyhow::ensure!(
            !aborted || resident::writer_unit_gone(resident, attempt).await,
            "The aborted console collector is still present"
        );
        None
    };

    let position = worker
        .worker_command
        .iter()
        .position(|arg| arg == "--profile")
        .context("No selected Claude worker profile")?;
    anyhow::ensure!(position > 0, "No selected Claude launcher");
    let profile = worker
        .worker_command
        .get(position + 1)
        .context("Claude worker profile missing")?;
    let mut child = tokio::process::Command::new(&worker.worker_command[0])
        .args(&worker.worker_command[1..position])
        .args([
            if sdk_receipt {
                "--sdk-topic-receipt"
            } else {
                receipt_flag
            },
            profile,
        ])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdin = child.stdin.take().context("Console receipt pipe missing")?;
    let mut request = serde_json::to_vec(&json!({"topicId":session.id.to_string(),
        "inputId":id,"sessionId":native,"workspace":session.cwd}))?;
    request.push(b'\n');
    stdin.write_all(&request).await?;
    drop(stdin);
    let output = tokio::time::timeout(std::time::Duration::from_secs(10), child.wait_with_output())
        .await??;
    anyhow::ensure!(
        output.status.success(),
        "No matching native receipt from this console"
    );
    if sdk_receipt {
        anyhow::ensure!(
            serde_json::from_slice::<Value>(&output.stdout)?
                == json!({"topicId":session.id.to_string(),
                "inputId":id,"sessionId":native,"workspace":session.cwd,"mode":"sdk"}),
            "Selected topic is not on the ordinary Claude worker"
        );
        let scope = store.claude_sdk_abort_scope(&input, local, native)?;
        if sdk_quota {
            resident::verify_claude_sdk_quota_terminal(resident, attempt, id, native, &scope)?;
        } else {
            resident::verify_retired_claude_sdk(resident, attempt, id, native, &scope)?;
        }
        store.reconcile_retired_claude(
            &input,
            local,
            attempt,
            native,
            &scope,
            if sdk_quota {
                "native_claude_quota_resume_observed"
            } else {
                "native_claude_sdk_abort_observed"
            },
        )?;
        return Ok(
            json!({"instruction":id,"local_turn":local,"phase":"uncertain",
            "native_session":native,"reply":"unconfirmed","resume_fence":"reconciled"}),
        );
    }
    if unanswered && let Some(root) = root.as_ref() {
        let receipt: crate::store::ConsoleUnansweredReceipt =
            serde_json::from_slice(&output.stdout)?;
        store.reconcile_unanswered_console_correction(&input, root, local, attempt, &receipt)?;
        return Ok(
            json!({"instruction":id,"local_turn":local,"phase":"accepted",
            "native_session":native,"reply":"unconfirmed","resume_fence":"reconciled"}),
        );
    }
    if receipt_flag == "--console-input-receipt" {
        let receipt: crate::store::ConsoleUnansweredReceipt =
            serde_json::from_slice(&output.stdout)?;
        store.reconcile_native_handoff_acceptance(&input, local, attempt, &receipt)?;
        super::topic_publications::wake(app.shared.clone(), input.target);
        return Ok(
            json!({"instruction":id,"local_turn":local,"phase":"accepted",
                         "native_session":native,"reply":"unconfirmed"}),
        );
    }
    let receipt: crate::store::ConsoleTerminalReceipt = serde_json::from_slice(&output.stdout)?;
    let deliveries = if let Some(root) = root {
        store.recover_late_claude_correction(&input, &root, local, attempt, &receipt)?
    } else {
        store.recover_claude_console_terminal(&input, local, attempt, &receipt, cfg.entry())?
    };
    super::topic_publications::wake(app.shared.clone(), input.target);
    super::routing::publish_results(app, human, deliveries);
    Ok(json!({"instruction":id,"local_turn":local,"phase":"accepted","native_session":native}))
}

#[cfg(target_os = "linux")]
pub(super) async fn recover_resident_turn(
    app: &super::App,
    selected: crate::store::ResidentRecovery,
    cancel_slot: &super::stop_orders::CancelSlot,
) -> Result<()> {
    use crate::{interaction::MatrixDestination, store::MatrixAuthor};
    let input = &selected.instruction;
    let cfg = super::routing::profile(&app.shared)?;
    let (engine, profile) = cfg
        .portable_route(input.target)
        .context("Resident route changed")?;
    let requested = input
        .target_execution
        .as_ref()
        .context("Resident execution binding missing")?;
    let config = profile
        .resident_worker
        .as_ref()
        .filter(|_| {
            requested.harness == engine.harness()
                && requested.body.as_ref() == Some(&profile.transport.source)
        })
        .context("Resident worker selection changed")?;
    let MatrixDestination::Body {
        being_ref,
        embodiment_id,
    } = &profile.transport.source
    else {
        anyhow::bail!("Resident recovery requires an authenticated body");
    };
    let source = MatrixAuthor {
        being_ref: being_ref.clone(),
        embodiment_id: embodiment_id.clone(),
    };
    let (_, receiving_body) =
        super::matrix::authenticate_foreground_body(&profile.transport, &source).await?;
    anyhow::ensure!(
        receiving_body == selected.body,
        "Resident execution identity changed"
    );
    let schema = worker_schema(engine, profile.agy_cli);
    let store = &app.shared.store;
    let local = input
        .local_turn
        .context("Resident result missing its local turn")?;
    let native = input
        .native_thread
        .as_deref()
        .context("Resident result missing its native thread")?;
    let resident::ReattachedWorker {
        input: mut wire_input,
        mut output,
        mut replied_call,
        controller,
        mut steer_ids,
        mut goal_clear_ids,
        live_goal_clear,
        mut interrupt_sent,
        targeted_interrupt,
        steering,
        steer_modes,
        progress_after,
        workspace,
    } = resident::reattach_committed(
        config,
        &input.id,
        &selected.attempt,
        schema,
        selected.cursor,
    )
    .await?;
    anyhow::ensure!(
        store.adopt_resident_recovery(&selected, &steer_ids, &goal_clear_ids)?,
        "Resident owner, target or retained cursor changed"
    );
    let cancel = tokio_util::sync::CancellationToken::new();
    if targeted_interrupt && !interrupt_sent {
        let stop = super::stop_orders::TurnStop::new(cancel.clone());
        stop.bind(store, local);
        *cancel_slot.lock().expect("cancel mutex poisoned") = Some(stop);
    }
    let author = store.interaction_author(&input.id, input.human_id)?;
    let human_authored = author.is_none();
    let attributed_root = supports_attributed_steering(engine, author.as_ref());
    let quota_resume = engine == ForegroundEngine::Claude
        && author
            .as_ref()
            .is_some_and(|value| value["kind"] == "quota_recovery");
    let session = store
        .get_session(input.target)?
        .filter(|session| session.id == input.target_session)
        .context("Recovered topic workspace is missing")?;
    let mut recovered_steering = workspace
        .as_deref()
        .filter(|workspace| {
            steering
                && *workspace == session.cwd.as_path()
                && (human_authored
                    || attributed_root
                    || quota_resume
                    || human_steerable_engine(engine))
        })
        .map(|workspace| {
            let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
            WorkerSteering {
                app,
                root: SteerRoot::Routed(input),
                workspace,
                human_ids: Vec::new(),
                active: super::ActiveTurnSteerHandle {
                    harness: engine.harness(),
                    turn_id: local,
                    attributed_root,
                    claude_goal_clear: Default::default(),
                    physical_turn: Default::default(),
                    sender,
                    attachments: Default::default(),
                    controller_hint: None,
                    steer_gate: Default::default(),
                    steer_modes: Default::default(),
                },
                receiver,
                sent: Vec::new(),
            }
        });
    let mut goal_condition = if live_goal_clear {
        Some(
            input
                .active_claude_goal_condition()
                .context("Resident Claude goal condition is missing")?,
        )
    } else {
        None
    };
    // The successor found the worker gone without a native outcome: a cut.
    let mut worker_exited = false;
    let mut unsettled_goal_clears = goal_clear_ids
        .iter()
        .cloned()
        .collect::<std::collections::HashSet<_>>();
    let mut pending_goal_response = None;
    let mut steer_ready = false;
    let mut progress = (engine == ForegroundEngine::Claude
        && human_authored
        && input.origin.message_id.is_some()
        && !super::routing::relayed(input)
        && input.target.chat_id > 0
        && app.shared.config.telegram.enabled
        && app.shared.config.telegram.use_message_drafts)
        .then(|| WorkerProgress::telegram(&app.shared, input.target, local));
    let muse_command = input.native_muse_command_id.map(|id| id.to_string());
    let mut steer_results = Vec::new();
    let mut accepted_steers = std::collections::HashSet::new();
    let mut outcome = loop {
        let observed = tokio::select! {
            biased;
            _ = app.shared.shutdown.cancelled() => return Ok(()),
            observed = output.observe() => observed?,
            _ = cancel.cancelled(), if targeted_interrupt && !interrupt_sent => {
                wire_input.send(json!({"schema":schema,"type":"interrupt","inputId":input.id,
                    "sessionId":selected.attempt})).await?;
                interrupt_sent = true;
                continue;
            }
            queued = async {
                match recovered_steering.as_mut().filter(|_| steer_ready && !interrupt_sent) {
                    Some(adapter) => adapter.receiver.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(request) = queued {
                    let adapter = recovered_steering.as_mut()
                        .context("Recovered steering became unavailable")?;
                    if engine == ForegroundEngine::Claude
                        && crate::interaction::ClaudeGoalClear::from_command(&request.text).is_some()
                    {
                        let eligible = goal_condition.as_deref().filter(|_| {
                            unsettled_goal_clears.is_empty()
                                && goal_clear_ids.len() < MAX_WORKER_STEERS
                        });
                        let Some(condition) = eligible else {
                            let _ = request.response.send(Err(crate::codex::CodexSteerError::Rejected(
                                "This turn cannot accept another goal control".into())));
                            continue;
                        };
                        if request.client_message_id.as_ref().is_some_and(|id| goal_clear_ids.contains(id)) {
                            let _ = request.response.send(Err(crate::codex::CodexSteerError::Undetermined(
                                "This goal control already has a retained native write".into())));
                            continue;
                        }
                        match adapter.authorize(&request).await {
                            Ok(operation) => {
                                wire_input.send(json!({"schema":schema,"type":"goal_clear",
                                    "inputId":input.id,"sessionId":selected.attempt,
                                    "operationId":operation,"nativeSessionId":native,"condition":condition})).await?;
                                unsettled_goal_clears.insert(operation.clone());
                                goal_clear_ids.push(operation.clone());
                                pending_goal_response = Some((operation, request.response));
                            }
                            Err(error) => {
                                let _ = request.response.send(Err(crate::codex::CodexSteerError::Rejected(error.to_string())));
                            }
                        }
                    } else if request.client_message_id.as_deref().is_some_and(|id| steer_ids.iter().any(|prior| prior == id)) {
                        let _ = request.response.send(Err(crate::codex::CodexSteerError::Undetermined(
                            "This correction already has a retained native write".into(),
                        )));
                    } else if steer_ids.len() >= MAX_WORKER_STEERS {
                        let _ = request.response.send(Err(crate::codex::CodexSteerError::Rejected(
                            "This turn cannot accept more corrections".into(),
                        )));
                    } else if let Some((id, text)) = adapter.prepare(request).await {
                        let mut steer = json!({"schema":schema,"type":"steer","inputId":input.id,
                            "sessionId":selected.attempt,"id":id,"text":text});
                        if let Some(kind) =
                            steer_modes.and_then(|modes| adapter.priority_kind(&id, modes))
                        {
                            steer["priority"] = json!("human");
                            steer["kind"] = json!(kind);
                        }
                        wire_input.send(steer).await?;
                        steer_ids.push(id);
                    }
                } else {
                    steer_ready = false;
                }
                continue;
            }

        };
        let frame = match observed {
            resident::WorkerObservation::Frame(frame) => frame,
            resident::WorkerObservation::Exited => {
                // The independent worker exited and no native terminal frame
                // exists. Retain the attempt as uncertain without inferring that
                // work or corrections did not reach the provider.
                worker_exited = true;
                break json!({"phase":"uncertain", "sessionId": native});
            }
        };
        anyhow::ensure!(
            frame["schema"] == schema
                && frame["inputId"] == input.id
                && frame["sessionId"] == selected.attempt,
            "Resident output no longer matches its admitted turn"
        );
        match frame["type"].as_str() {
            Some("input_accepted") => {
                anyhow::ensure!(
                    frame["nativeSessionId"] == native,
                    "Resident acceptance thread changed"
                );
                if store.record_routed_input_acceptance(
                    input,
                    local,
                    native,
                    Some(cfg.entry()),
                    Some((&selected.attempt, output.cursor())),
                )? {
                    super::topic_publications::wake(app.shared.clone(), input.target);
                    let _ = super::topic_publications::recover_handoffs(app.shared.clone());
                }
            }
            Some("native_progress") => {
                if let Some(progress) = progress.as_mut() {
                    progress.receive(&frame["progress"], output.cursor() > progress_after);
                }
            }
            Some("steer_ready") if steering => {
                anyhow::ensure!(
                    !steer_ready && frame.as_object().is_some_and(|object| object.len() == 4),
                    "Recovered steering readiness changed"
                );
                if let Some(adapter) = &recovered_steering {
                    *adapter
                        .active
                        .steer_modes
                        .lock()
                        .expect("steer mode mutex poisoned") = steer_modes;
                    *adapter
                        .active
                        .claude_goal_clear
                        .lock()
                        .expect("goal control mutex poisoned") = goal_condition.clone();
                    super::routing::started(app, input.target, &input.id, adapter.active.clone())?;
                    steer_ready = true;
                }
            }
            Some("steer_accepted")
                if steering
                    && matches!(engine, ForegroundEngine::Claude | ForegroundEngine::Muse) =>
            {
                let ids = frame["ids"]
                    .as_array()
                    .filter(|ids| {
                        !ids.is_empty()
                            && ids.len() <= MAX_WORKER_STEERS
                            && frame.as_object().is_some_and(|object| object.len() == 5)
                    })
                    .context("Recovered native correction receipt is invalid")?;
                let mut accepted = Vec::with_capacity(ids.len());
                for value in ids {
                    let id = value
                        .as_str()
                        .context("Recovered correction has no identifier")?;
                    anyhow::ensure!(
                        steer_ids.iter().any(|sent| sent == id) && !accepted.contains(&id),
                        "Recovered correction receipt has an unknown or repeated ID"
                    );
                    accepted.push(id);
                }
                let receipts =
                    super::silence::steers_awaiting_receipt(&app.shared, input.human_id, &accepted);
                store.acknowledge_claude_steer(input, local, &accepted, Some(cfg.entry()), true)?;
                if let Some(adapter) = &recovered_steering {
                    super::routing::steers_settled(app, input.target, &adapter.active, &accepted);
                }
                accepted_steers.extend(accepted.into_iter().map(str::to_owned));
                super::topic_publications::wake(app.shared.clone(), input.target);
                super::silence::steer_receipts(
                    &app.shared,
                    input.target,
                    input.human_id,
                    goal_condition.is_some(),
                    &receipts,
                );
            }
            Some("steer_reply") if steering && engine == ForegroundEngine::Claude => {
                publish_live_claude_correction(app, input, local, &frame, &accepted_steers)?;
            }
            Some("goal_control_result")
                if live_goal_clear && engine == ForegroundEngine::Claude =>
            {
                let operation = frame["operationId"]
                    .as_str()
                    .filter(|id| unsettled_goal_clears.remove(*id))
                    .context("Resident Claude goal receipt has no unsettled write")?;
                let condition = input
                    .active_claude_goal_condition()
                    .context("Resident Claude goal condition is missing")?;
                let result =
                    settle_claude_goal_control(app, input, local, operation, &condition, &frame)?;
                if frame["phase"] != "known_unsent" {
                    goal_condition = None;
                    if let Some(adapter) = &recovered_steering {
                        adapter
                            .active
                            .claude_goal_clear
                            .lock()
                            .expect("goal control mutex poisoned")
                            .take();
                    }
                }
                if pending_goal_response
                    .as_ref()
                    .is_some_and(|(id, _)| id == operation)
                {
                    let (_, response) = pending_goal_response
                        .take()
                        .expect("matched goal operation");
                    let _ = response.send(result);
                } else if let Err(error) = result {
                    let phase = if matches!(error, crate::codex::CodexSteerError::Rejected(_)) {
                        crate::interaction::TransportPhase::Rejected
                    } else {
                        crate::interaction::TransportPhase::Uncertain
                    };
                    store.interaction_transport(operation, input.human_id, local, phase, None)?;
                }
            }
            Some("steer_tool_decision") if steer_modes.is_some() => {
                log_steer_tool_decision(&frame);
            }
            Some("steer_stop") if steer_modes.is_some() && steer_ready => {
                let (stop, reason) =
                    steer_stop(&frame).context("Recovered native stop order is invalid")?;
                anyhow::ensure!(
                    !accepted_steers.contains(stop)
                        && steer_ids.iter().any(|id| id == stop)
                        && recovered_steering
                            .as_mut()
                            .is_some_and(|adapter| adapter.withdraw_stop(stop)),
                    "Recovered stop order names an unknown or accepted correction"
                );
                steer_ids.retain(|id| id != stop);
                log_stop_order(reason);
                if targeted_interrupt && !interrupt_sent {
                    wire_input
                        .send(
                            json!({"schema":schema,"type":"interrupt","inputId":input.id,
                        "sessionId":selected.attempt}),
                        )
                        .await?;
                    interrupt_sent = true;
                }
            }
            Some("steer_result") if steering => {
                anyhow::ensure!(steer_results.len() < MAX_WORKER_STEERS
                    && frame.as_object().is_some_and(|object| object.len() == 6)
                    && frame["ids"].as_array().is_some_and(|ids| !ids.is_empty() && ids.len() <= MAX_WORKER_STEERS)
                    && (frame["text"].is_null() || frame["text"].as_str().is_some_and(|text| !text.trim().is_empty() && text.len() <= 65536)),
                    "Recovered correction result is invalid");
                steer_results.push(json!({"ids":frame["ids"], "text":frame["text"]}));
            }
            Some("controller_call") if controller => {
                let call = frame["callId"]
                    .as_u64()
                    .context("Recovered controller call has no ID")?;
                anyhow::ensure!(
                    controller_frame_matches(&frame, native, call)
                        && call > 0
                        && call <= replied_call + 1,
                    "Recovered controller call changed"
                );
                if call <= replied_call {
                    // The independent worker already has the reply.
                    continue;
                }
                let retained =
                    store.claim_resident_controller(local, &selected.attempt, call, &frame)?;
                let response = match retained {
                    ResidentControllerClaim::Settled(response) => response,
                    ResidentControllerClaim::Unconfirmed => {
                        let response = controller_response(&frame, false,
                            "This call may already have taken effect. Inspect its retained outcome before retrying.".into())?;
                        store.settle_resident_controller(
                            local,
                            &selected.attempt,
                            call,
                            &response,
                        )?;
                        response
                    }
                    ResidentControllerClaim::Fresh => {
                        let invocation = ToolInvocation {
                            local_turn: local,
                            harness: engine.harness(),
                            native_session: native.to_owned(),
                            native_turn: input.id.clone(),
                            tool: "interaction_controller".into(),
                            namespace: None,
                            arguments: json!({"operation":frame["operation"],"arguments":frame["arguments"]}),
                        };
                        let reply = super::session_requests::tool_call(
                            app.clone(),
                            input.target,
                            input.human_id,
                            invocation,
                            app.shared.shutdown.child_token(),
                            Some(local),
                        )
                        .await
                        .context("Recovered controller reply unavailable")?;
                        let response = controller_response(&frame, reply.success, reply.text)?;
                        store.settle_resident_controller(
                            local,
                            &selected.attempt,
                            call,
                            &response,
                        )?;
                        response
                    }
                };
                wire_input.send(response).await?;
                replied_call = call;
            }
            Some("outcome") => {
                let mut outcome = frame["outcome"]
                    .as_object()
                    .cloned()
                    .context("Resident worker outcome is invalid")?;
                anyhow::ensure!(
                    submitted_worker_outcome_matches(
                        engine,
                        Some(native),
                        muse_command.as_deref(),
                        interrupt_sent,
                        profile.agy_cli || profile.goose_topic_store_id.is_some(),
                        &frame["outcome"],
                    ),
                    "Resident outcome needs further reconciliation"
                );
                output.finish().await?;
                outcome.remove("steerResults");
                outcome.remove("gatewayQuotaRecoveryProfile");
                outcome.remove("gatewayHandoffQuotaProfile");
                outcome.remove("resumeUnavailableBody");
                outcome.remove("contextUnavailable");
                let mut outcome = Value::Object(outcome);
                validate_steer_outcome(
                    engine.harness(),
                    steer_ids.len(),
                    |id| steer_ids.iter().any(|sent| sent == id),
                    &outcome,
                    &steer_results,
                    &accepted_steers,
                )?;
                if steering {
                    outcome["steerResults"] = json!(steer_results);
                }
                break outcome;
            }
            _ => anyhow::bail!("Resident callback or steer needs further reconciliation"),
        }
        if output.cursor() == progress_after
            && let Some(progress) = progress.as_ref()
        {
            if progress.text.is_empty() {
                progress.working();
            } else {
                progress.publish_text();
            }
        }
    };
    outcome["residentAttempt"] = json!(selected.attempt);
    outcome["residentSchema"] = json!(schema);
    outcome["residentOutputCursor"] = json!(output.cursor());
    drop(progress);
    let artifact_job = if outcome["phase"] == "completed" && cfg.artifact_store.is_some() {
        selected.output_anchor.as_ref().and_then(|anchor| {
            match super::artifact_outputs::reopen_routed_output(anchor) {
                Ok(workspace) => routed_artifact_job(app, input, &workspace),
                Err(error) => {
                    tracing::warn!(%error, "Resident generated files could not be collected");
                    None
                }
            }
        })
    } else {
        None
    };
    if human_authored {
        retain_complete_claude_reply(engine, &mut outcome);
    }
    let deliveries = store.finish_routed_portable(
        input,
        local,
        &outcome,
        Some(cfg.entry()),
        artifact_job.as_ref(),
    )?;
    if outcome["phase"] == "subscription_limited" {
        // A quota-failed local session request returns through the hold pass.
        app.shared.goal_recovery_wakeup.notify_one();
    }
    // The settled turn's stage (done, failed) on the human's original.
    super::acceptance_reactions::wake(&app.shared);
    if !cancel.is_cancelled()
        && let Some(failure) = super::silence::portable_failure(&outcome)
    {
        super::silence::observe(
            &app.shared,
            input.target,
            &input.id,
            input.human_id,
            &format!("turn:{local}"),
            failure.as_deref(),
        );
    }
    // A visible handoff may have settled with a non-success state.
    let _ = super::topic_publications::recover_handoffs(app.shared.clone());
    if worker_exited {
        match store.mark_rollout_cut(&input.id, "resident_worker_exited") {
            Ok(true) => app.shared.goal_recovery_wakeup.notify_one(),
            Ok(false) => tracing::warn!(
                instruction = input.id,
                "Exited resident turn not marked as a rollout cut"
            ),
            Err(error) => tracing::warn!(%error, "Rollout cut receipt unavailable"),
        }
    }
    if artifact_job.is_some() && super::artifact_outputs::recover(app.shared.clone()).is_err() {
        tracing::warn!("Generated file recovery remains pending");
    }
    if let Some(steering) = recovered_steering {
        steering.resolve(&outcome)?;
    }
    let receipt_reconciled = engine == ForegroundEngine::Claude
        && outcome["phase"] == "uncertain"
        && !cancel.is_cancelled()
        && !app.shared.shutdown.is_cancelled()
        && reconcile_retired_handoff(app, input.human_id, &input.id).await;
    if !receipt_reconciled {
        notice_routed_outcome(
            app,
            input,
            local,
            human_authored,
            human_authored && input.origin.message_id.is_some() && !super::routing::relayed(input),
        )?;
    }
    super::topic_publications::wake(app.shared.clone(), input.target);
    super::routing::publish_results(app, input.human_id, deliveries);
    super::goals::continue_gateway_goal(app, input, &outcome);
    drop(wire_input);
    drop(output); // Release the collector lease before retiring the committed broker.
    if resident::release_settled(config, &input.id, &outcome)
        .await
        .is_err()
    {
        tracing::warn!("The recovered resident worker still needs retirement");
    }
    Ok(())
}

fn routed_artifact_job(
    app: &super::App,
    input: &crate::interaction::Instruction,
    workspace: &super::TurnWorkspace,
) -> Option<Value> {
    match super::artifact_outputs::job_at_completion(workspace) {
        Ok(Some(mut job)) => {
            // A new output directory does not grant an attributed turn the
            // Telegram audience of a direct paired-human turn.
            job["publish_files"] = json!(
                app.shared
                    .store
                    .interaction_author(&input.id, input.human_id)
                    .is_ok_and(|a| a.is_none())
                    && super::topic_publications::enabled(
                        &app.shared,
                        input.target,
                        input.human_id
                    )
            );
            Some(job)
        }
        Ok(None) => None,
        Err(error) => {
            tracing::warn!(%error, "Generated files remain in the turn workspace");
            None
        }
    }
}

pub(super) async fn run_routed_portable(
    app: &super::App,
    request: &crate::models::TurnRequest,
    input: &crate::interaction::Instruction,
    slot: super::stop_orders::CancelSlot,
) -> Result<()> {
    use crate::{interaction::MatrixDestination, store::MatrixAuthor};
    let cfg = super::routing::profile(&app.shared)?;
    let selected = input
        .target_execution
        .as_ref()
        .context("Routed portable selection is missing")?;
    let body = selected
        .body
        .as_ref()
        .context("Routed portable body is missing")?;
    let (engine, config) = cfg
        .portable_route(input.target)
        .filter(|(engine, config)| {
            engine.harness() == selected.harness && &config.transport.source == body
        })
        .context("Routed portable body or harness changed")?;
    let MatrixDestination::Body {
        being_ref,
        embodiment_id,
    } = body
    else {
        anyhow::bail!("Routed worker requires an authenticated body");
    };
    let source = MatrixAuthor {
        being_ref: being_ref.clone(),
        embodiment_id: embodiment_id.clone(),
    };
    let store = &app.shared.store;
    let cancel = app.shared.shutdown.child_token();
    let stop = super::stop_orders::TurnStop::new(cancel.clone());
    *slot.lock().expect("cancel mutex poisoned") = Some(stop.clone());
    let session = store
        .get_session(request.session_key)?
        .filter(|session| session.id == input.target_session)
        .context("Selected topic session changed")?;
    // The owner-configured target harness supersedes the creation profile. A
    // topic created for one harness and later moved by its owner (for example
    // Codex to Claude through the topic migration) keeps no selection from the
    // harness it no longer runs on.
    let selected_profile = store
        .empty_topic_profile(input.target, input.human_id)?
        .filter(|profile| profile.harness == engine.harness());
    if let Some(profile) = selected_profile.as_ref()
        && matches!(
            engine,
            ForegroundEngine::Claude | ForegroundEngine::Qwen | ForegroundEngine::MiniMax
        )
    {
        let configured = super::creation::empty_workspace(&cfg, profile)?;
        // A created topic runs in its own permanent folder (#1441).
        let permanent = store.topic_folder(input.target, input.human_id)?;
        anyhow::ensure!(
            configured == session.cwd || permanent.as_ref() == Some(&session.cwd),
            "Selected topic worker workspace changed"
        );
    }
    let author = store.interaction_author(&input.id, input.human_id)?;
    // A handoff starts its work in the first turn. Only an acknowledgement
    // retained by an earlier release still pins its work to that native session.
    let acknowledgement_work_pin =
        store.handoff_acknowledgement_work_pin(&input.id, input.human_id)?;
    #[cfg(target_os = "linux")]
    if engine == ForegroundEngine::Claude
        && claude_writer_recovery_source(author.as_ref(), input.human_id)
        && !crate::interaction::native_claude_goal(&input.text)
        && !cancel.is_cancelled()
        && (author.is_some() || store.interaction_paired_original(&input.id, input.human_id)?)
        && let Some(resident) = config.resident_worker.as_ref()
    {
        repair_claude_writer_boundary(app, resident, input.target_session, input.human_id).await;
    }
    let Some((local, routed_host_access)) = store.begin_routed_portable(input, request)? else {
        return Ok(());
    };
    stop.bind(store, local);
    // Antigravity cannot take a message into its running turn: the human's
    // messages that queued behind it are proposed for this turn's prompt, each
    // with its own surface line, as Codex and Claude take them at a turn's
    // start. They join the turn only when it is exposed.
    let joined = if engine == ForegroundEngine::Antigravity {
        store.propose_routed_portable_batch(input, &request.prompt)?
    } else {
        (request.prompt.clone(), Vec::new())
    };
    let batched_request;
    let request = if joined.1.is_empty() {
        request
    } else {
        batched_request = crate::models::TurnRequest {
            prompt: joined.0.clone(),
            ..request.clone()
        };
        &batched_request
    };
    let human_authored = author.is_none();
    let original_source = store.interaction_source(&input.id, input.human_id)?;
    let forwarded = store.routed_telegram_forward(&original_source)?.is_some();
    let direct_original = human_authored
        && !forwarded
        && input.origin.message_id.is_some()
        && !super::routing::relayed(input);
    let transcribed_original = original_source.transcription.is_some();
    let quota_profile = (engine == ForegroundEngine::Claude
        && direct_original
        && cfg.claude_quota_resume(input.target.thread_id)
        && !transcribed_original
        && request.attachments.is_empty()
        && selected_profile.is_none()
        && !input.text.trim_start().starts_with('/')
        && input.text.len() <= 8000)
        .then(|| super::execution_status::claude_quota_profile(&config.worker_command))
        .flatten()
        .or_else(|| {
            (matches!(
                engine,
                ForegroundEngine::Muse | ForegroundEngine::Antigravity
            ) && direct_original
                && cfg.provider_quota_resume(engine, input.target.thread_id)
                && !transcribed_original
                && request.attachments.is_empty()
                && !input.text.trim_start().starts_with('/')
                && input.text.len() <= 8000)
                .then(|| {
                    super::execution_status::portable_quota_profile(engine, &config.worker_command)
                })
                .flatten()
        });
    let handoff_quota_profile = (engine == ForegroundEngine::Claude
        && author
            .as_ref()
            .is_some_and(|source| source["kind"] == "session_request"))
    .then(|| super::execution_status::claude_quota_profile(&config.worker_command))
    .flatten();
    let quota_context = author.as_ref().filter(|a| a["kind"] == "quota_recovery");
    let handoff_quota_pin = author.as_ref().and_then(|a| {
        (a["kind"] == "session_request")
            .then(|| a.get("handoff_quota_pin"))
            .flatten()
    });
    let quota_pin = quota_context.or(handoff_quota_pin);
    // Retain the controller catalog on a canonical result so its receiving
    // turn can resume the requesting session. The journal checks each action
    // against its current input, and a result cannot authorize new work.
    let paired_work = human_authored
        || author.as_ref().is_some_and(|a| {
            matches!(
                a["kind"].as_str(),
                Some(
                    "session_request"
                        | "session_result"
                        | "quota_recovery"
                        | "goal_continuation"
                        | crate::store::LATE_AUTHOR
                        | "rollout_continuation"
                )
            )
        });
    let claude_topic = (engine == ForegroundEngine::Claude
        && config
            .worker_command
            .iter()
            .any(|arg| arg == "--topic-models-v1"))
    .then_some(session.id);
    // A Claude topic and a Muse topic (its 3D models) return generated files.
    let output_workspace = ((claude_topic.is_some() || engine == ForegroundEngine::Muse)
        && routed_host_access
        && paired_work
        && !crate::interaction::native_claude_goal(&input.text))
    .then(|| super::turns::prepare_topic_turn_workspace(&session, local))
    .and_then(|result| match result {
        Ok(workspace) => Some(workspace),
        Err(error) => {
            tracing::warn!(%error, "Generated file workspace unavailable");
            None
        }
    });
    let output_anchor = output_workspace
        .as_ref()
        .filter(|_| cfg.artifact_store.is_some())
        .and_then(
            |workspace| match super::artifact_outputs::routed_output_anchor(workspace) {
                Ok(anchor) => anchor,
                Err(error) => {
                    tracing::warn!(%error, "Generated file workspace could not be retained");
                    None
                }
            },
        );
    let attributed_steer_root = supports_attributed_steering(engine, author.as_ref());
    // Every turn of a harness with a safe native injection point negotiates
    // steering, whoever started it (a human original, a session request or
    // return, a goal round, a late packet): the paired human's later original
    // enters it at the next tool boundary instead of waiting behind it.
    let mut steering = (routed_host_access && human_steerable_engine(engine)).then(|| {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        WorkerSteering {
            app,
            root: SteerRoot::Routed(input),
            human_ids: Vec::new(),
            workspace: session.cwd.as_path(),
            active: super::ActiveTurnSteerHandle {
                harness: engine.harness(),
                turn_id: local,
                attributed_root: attributed_steer_root,
                claude_goal_clear: Default::default(),
                physical_turn: Default::default(),
                sender,
                attachments: Default::default(),
                controller_hint: None,
                steer_gate: Default::default(),
                steer_modes: Default::default(),
            },
            receiver,
            sent: Vec::new(),
        }
    });

    #[cfg(target_os = "linux")]
    let mut resident_retirements = Vec::new();
    // A pipe worker that failed after its native exposure: execute_worker
    // killed and reaped its whole process group before returning.
    let mut reaped_exposed_writer = false;
    let arbiter_deadline = super::goals::arbiter_turn_deadline(&app.shared, input.target, &cancel);
    let mut outcome = async {
        // The retained Conversation original is paired even when its prompt
        // needs a routed envelope. Session requests and results cannot attach
        // files using the paired authority they inherit for host tools.
        anyhow::ensure!(
            request.attachments.is_empty()
                || ((engine == ForegroundEngine::Claude
                    || config.agy_cli
                    || engine == ForegroundEngine::Muse)
                    && routed_host_access && human_authored),
            "Routed worker attachments require a paired human and an attachment-capable route"
        );
        let body = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(anyhow::anyhow!("Routed worker cancelled")),
            result = super::matrix::foreground_turn_body(&app.shared.store, &config.transport, &source) => result,
        }?;
        // Only the dedicated, paired controller operation can produce a
        // session-authored native goal command.
        let native_goal_rearm = author.as_ref().is_some_and(|a| {
            a["kind"] == "goal_continuation" && a["native_goal_rearm"] == true
        });
        let session_goal = engine == ForegroundEngine::Claude
            && routed_host_access
            && !transcribed_original
            && request.attachments.is_empty()
            && author.as_ref().is_some_and(|a| {
                (a["kind"] == "session_request" && a["claude_goal"] == true)
                    // Gateway re-arms a native goal blocked outside a Gateway turn.
                    || native_goal_rearm
            })
            && crate::interaction::native_claude_goal(&input.text);
        let owned_goal = engine == ForegroundEngine::Claude
            && routed_host_access
            && human_authored
            && !forwarded
            && !transcribed_original
            && request.attachments.is_empty()
            && crate::interaction::native_claude_goal(&input.text);
        let conversation_goal = owned_goal
            && !direct_original
            && store.routed_conversation_claude_goal(input)?;
        anyhow::ensure!(
            !crate::interaction::native_claude_goal(&request.prompt)
                || direct_original
                || conversation_goal
                || session_goal,
            "Direct Conversation goal no longer matches its retained selection"
        );
        let native_goal_command =
            (owned_goal && (direct_original || conversation_goal)) || session_goal;
        // A new status or clear command can address a goal that is still
        // active after the preceding invocation ended without a result.
        let goal_control = native_goal_command && crate::interaction::native_claude_goal_control(&input.text);
        let explicit_quota_scope = quota_pin.and_then(|quota| quota["pinned_native_scope"].as_str());
        let rollout_pin = author
            .as_ref()
            .filter(|a| engine == ForegroundEngine::Claude && a["kind"] == "rollout_continuation");
        let mut resume = if let Some(pin) = rollout_pin {
            // The cut turn never completed, so the ordinary candidates omit its
            // session. The continuation was admitted for exactly this session.
            let scope = pin["native_scope"].as_str().context("Missing cut Claude scope")?;
            anyhow::ensure!(crate::store::valid_claude_scope(scope), "Invalid cut Claude scope");
            vec![crate::store::ClaudeContinuation {
                session_id: pin["native_session"].as_str().context("Missing cut Claude session")?.to_owned(),
                scope: scope.to_owned(),
                quota_boundary: false,
            }]
        } else if let Some(scope) = explicit_quota_scope {
            let quota = quota_pin.context("Missing quota continuation")?;
            anyhow::ensure!(engine == ForegroundEngine::Claude && crate::store::valid_claude_scope(scope),
                "Invalid pinned Claude scope");
            vec![crate::store::ClaudeContinuation {
                session_id: quota["pinned_native_session"].as_str().context("Missing pinned Claude session")?.to_owned(),
                scope: scope.to_owned(),
                quota_boundary: false,
            }]
        } else if engine == ForegroundEngine::Claude {
            store.routed_claude_continuations(local, &body, goal_control)?
        } else {
            Vec::new()
        };
        let predecessor = store.topic_native_predecessor(local)?;
        if engine == ForegroundEngine::Claude && let Some(previous) = predecessor.as_ref() {
            resume.retain(|prior| &prior.session_id == previous);
            if resume.is_empty() {
                return Ok(json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"}));
            }
        }
        if engine == ForegroundEngine::Claude
            && let Some((pinned, scope)) = &acknowledgement_work_pin
        {
            resume.retain(|prior| &prior.session_id == pinned && &prior.scope == scope);
            if resume.is_empty() {
                return Ok(json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"}));
            }
        }
        if let Some(pinned) = &input.recovered_claude_session {
            resume.retain(|prior| &prior.session_id == pinned);
            anyhow::ensure!(
                engine == ForegroundEngine::Claude && !resume.is_empty(),
                "The recovered Telegram original no longer has its selected Claude session"
            );
        }
        // The continuation is pinned to the exact worker profile it was
        // claimed for: Claude's subscription profile, or the Muse or agy
        // worker's command and profile fingerprint.
        let portable_quota = matches!(engine, ForegroundEngine::Muse | ForegroundEngine::Antigravity);
        let quota_profile_matches = |profile: Option<&str>| if portable_quota {
            profile.is_some()
                && super::execution_status::portable_quota_profile(engine, &config.worker_command).as_deref() == profile
        } else {
            super::execution_status::claude_quota_profile_matches(&config.worker_command, profile)
        };
        if let Some(quota)=quota_pin && !portable_quota {
            let pinned=quota["pinned_native_session"].as_str();
            anyhow::ensure!(
                (quota_context.is_none() || (cfg.claude_quota_resume(input.target.thread_id)
                    && selected_profile.is_none()))
                    && super::execution_status::claude_quota_profile_matches(&config.worker_command, quota["profile"].as_str())
                    && resume.first().is_some_and(|row| Some(row.session_id.as_str())==pinned),
                "Claude quota continuation no longer matches the selected native session or provider profile");
        }
        let goose_store = config.goose_topic_store_id.as_deref();
        let acp_workspace = if engine == ForegroundEngine::Muse || config.agy_cli || goose_store.is_some() {
            anyhow::ensure!(routed_host_access && paired_work,
                "ACP requires a paired original or attributed handoff in the selected workspace");
            let path = session.cwd.to_str().context("Invalid ACP workspace")?;
            anyhow::ensure!(session.cwd.is_absolute() && path.len() <= 4096,
                "Invalid ACP workspace");
            Some(path)
        } else {
            None
        };
        let acp_resume = acp_workspace
            .map(|workspace| store.routed_acp_session(local, engine.harness(), &body, workspace, goose_store))
            .transpose()?.flatten();
        if let Some(quota) = quota_pin && portable_quota {
            anyhow::ensure!(
                quota_context.is_some()
                    && cfg.provider_quota_resume(engine, input.target.thread_id)
                    && quota_profile_matches(quota["profile"].as_str())
                    && acp_resume.is_some()
                    && acp_resume.as_deref() == quota["pinned_native_session"].as_str(),
                "Portable quota continuation no longer matches the selected native session or worker profile");
        }
        if acp_workspace.is_some()
            && let Some((pinned, _)) = &acknowledgement_work_pin
            && acp_resume.as_deref() != Some(pinned)
        {
            return Ok(json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"}));
        }
        if config.agy_cli
            && let Some(workspace) = acp_workspace
            && let Some(author) = author.as_ref().filter(|a| a["kind"] == "session_result")
        {
            anyhow::ensure!(
                store.routed_acp_return_matches(input, author, acp_resume.as_deref(), workspace, &body)?,
                "Antigravity return cannot resume its requesting native session"
            );
        }
        let bounded_acp = matches!(engine, ForegroundEngine::Qwen | ForegroundEngine::MiniMax);
        let bounded_acp_resume = if bounded_acp {
            let workspace = session.cwd.to_str().context("Invalid ACP workspace")?;
            let native = store.routed_bounded_acp_continuation(local, engine.harness(), &body, workspace)?;
            if let Some(author) = author.as_ref().filter(|a| a["kind"] == "session_result") {
                anyhow::ensure!(
                    store.routed_acp_return_matches(input, author, native.as_deref(), workspace, &body)?,
                    "ACP return cannot resume its requesting native session"
                );
            }
            native
        } else {
            None
        };
        if bounded_acp
            && let Some((pinned, _)) = &acknowledgement_work_pin
            && bounded_acp_resume.as_deref() != Some(pinned)
        {
            return Ok(json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"}));
        }
        // A worker that never resumes (no ACP topic store and not a bounded ACP
        // harness, for example the release's stateless deploy canary worker on
        // a storeless Goose slot) starts every turn fresh by design: its
        // earlier native session is not continuity this turn could lose.
        // Fencing it left the canary topic unavailable after its first turn.
        let resumable = acp_workspace.is_some() || bounded_acp;
        if engine != ForegroundEngine::Claude
            && resumable
            && let Some(previous) = predecessor.as_deref()
            && acp_resume.as_deref().or(bounded_acp_resume.as_deref()) != Some(previous)
        {
            return Ok(json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"}));
        }
        let goal_resume = if native_goal_command && crate::interaction::claude_goal_resume(&input.text) {
            let selected = resume.first()
                .map(|candidate| store.routed_claude_goal_resume(input, local, candidate))
                .transpose()?.flatten();
            let Some(selected) = selected else {
                return Ok(json!({"phase":"not_submitted","reason":"claude_goal_control_unavailable"}));
            };
            resume.retain(|candidate| candidate.session_id == selected.native && candidate.scope == selected.scope);
            Some(selected)
        } else {
            None
        };
        let goal_resume_command = goal_resume.as_ref().map(|selected| format!("/goal {}", selected.condition));
        let human_original = direct_original || conversation_goal;
        let hold_prompt = if human_authored && !native_goal_command {
            super::session_requests::hold_runtime_context(store,input.human_id,input.target)?
                .and_then(|context| {
                    let body=format!("{context}\n\n[Current input]\n{}",request.prompt);
                    (body.len()<=16*1024).then_some(body)
                })
        } else if !native_goal_command && super::agreements::handoff(author.as_ref()) {
            // A handoff turn sees its project's open agreements, read-only.
            super::agreements::turn_context(&app.shared, input.target).await
                .map(|context| format!("{context}\n\n[Current input]\n{}", request.prompt))
                .filter(|body| body.len() <= 16 * 1024)
        } else { None };
        let (history_seed, project_checkpoint, verified_checkpoint) = if engine == ForegroundEngine::Claude
            && routed_host_access
            && human_authored
            && !native_goal_command
        {
            let history_seed = match store.routed_claude_history_seed(input, local, &body) {
                Ok(seed) => seed,
                Err(error) if error.is::<crate::store::ClaudeContextUnavailable>() => {
                    return Ok(json!({"phase":"not_submitted","contextUnavailable":true}));
                }
                Err(error) => return Err(error),
            };
            let startup = store.project_startup(input.target, cfg.entry(), input.human_id);
            let checkpoint = if startup.is_selected() {
                startup.context()
            } else {
                store
                    .topic_folder_claim(input.target, input.human_id)?
                    .and_then(|(folder, claim)| super::creation::topic_project_checkpoint(&folder, &claim))
            };
            (history_seed, checkpoint, Some(startup))
        } else {
            (None, None, None)
        };
        let interruption = if engine == ForegroundEngine::Claude
            && routed_host_access && human_authored && !native_goal_command
        {
            store.routed_claude_interruption(local, &body)?
        } else {
            None
        };
        let standing_identity = match &app.shared.config.identity_prompt {
            Some(identity) => {
                use crate::identity_prompt::IdentityHarness;
                let harness = match engine {
                    ForegroundEngine::Claude => Some(IdentityHarness::Claude),
                    ForegroundEngine::Antigravity if config.agy_cli => {
                        Some(IdentityHarness::Antigravity)
                    }
                    ForegroundEngine::Muse => Some(IdentityHarness::Muse),
                    _ => None,
                };
                match harness {
                    Some(harness) => identity.for_harness(harness, Some(session.id), &body)?,
                    None => None,
                }
            }
            None => None,
        };
        {
            let mut exposed = false;
            let mut quote_unavailable = false;
            let mut session_changed = false;
            let mut proposal_changed = false;
            let controller = ((engine == ForegroundEngine::Claude || config.agy_cli || bounded_acp) && routed_host_access && paired_work)
                .then_some(WorkerController {
                    app,
                    key: input.target,
                    human: input.human_id,
                    local_turn: local,
                    routed: true,
                });
            let (turn_selection, activation) = super::model_selection::turn_selection(
                &app.shared, engine, config, session.id)?;
            // A committed workspace migration resumes the same native session
            // from the new directory; the worker relocates its transcript first.
            let relocation = if engine == ForegroundEngine::Claude && routed_host_access {
                store.claude_workspace_relocation(input.target, session.id, &session.cwd)?
            } else {
                None
            };
            let model_activation = activation.as_ref().map(|snapshot| (snapshot, !goal_control));
            // A topic moved to Claude carries its prepared continuity block on
            // each work turn until one turn that carried it completes. The
            // history an R3 import prepared (core M5, C3) is the topic's own
            // record and rides on any of its work turns, host access or not.
            let continuity = if engine == ForegroundEngine::Claude
                && paired_work
                && !native_goal_command
                && !input.text.trim_start().starts_with('/')
            {
                store
                    .pending_continuity_seed(input.target, session.id)?
                    .filter(|seed| routed_host_access || seed.is_engine_history())
            } else {
                None
            };
            let continuity_start = continuity.as_ref().map(crate::store::ContinuitySeed::start_value);
            // A Muse topic whose retained session grew past the owner's
            // threshold may start a fresh native session seeded with the
            // topic checkpoint. The worker measures and decides; Gateway
            // fixes the threshold and the exact seed here.
            let lean_resume = match (engine, acp_resume.as_deref(), config.lean_resume_tokens) {
                (ForegroundEngine::Muse, Some(_), Some(threshold))
                    if acknowledgement_work_pin.is_none()
                        && !native_goal_command
                        && !input.text.trim_start().starts_with('/') =>
                {
                    let startup = store.project_startup(input.target, cfg.entry(), input.human_id);
                    let checkpoint = if startup.is_selected() {
                        startup.context()
                    } else {
                        store
                            .topic_folder_claim(input.target, input.human_id)?
                            .and_then(|(folder, claim)| {
                                super::creation::topic_project_checkpoint(&folder, &claim)
                            })
                    };
                    let (text, sha256) = store.lean_resume_seed(
                        input.target,
                        session.id,
                        input.human_id,
                        checkpoint.as_deref(),
                    )?;
                    Some(json!({"thresholdTokens":threshold,"seed":{"sha256":sha256,"text":text}}))
                }
                _ => None,
            };
            // CREATE_ONLY adapters require a distinct coordinate for each attempt.
            let attempt = uuid::Uuid::new_v4().to_string();
            let packet = hold_prompt.as_deref().unwrap_or(&request.prompt);
            let staged_packet = acknowledgement_work_pin
                .is_some()
                .then(|| super::handoff_acknowledgement::work_prompt(packet));
            let result = execute_worker(
                &config.worker_command,
                engine,
                WorkerTurn {
                    id: &input.id,
                    session: &attempt,
                    resume: &resume,
                    acp_topic: acp_workspace.map(|workspace| AcpTopicTurn {
                        workspace,
                        native_session_id: acp_resume.as_deref(),
                        store_id: goose_store,
                        lean_resume: lean_resume.as_ref(),
                        topic_id: (engine == ForegroundEngine::Muse || config.agy_cli)
                            .then_some(session.id),
                    }),
                    bounded_acp_resume: bounded_acp_resume.as_deref(),
                    human_original,
                    native_goal_command,
                    native_goal_rearm: author.as_ref().filter(|_| session_goal && native_goal_rearm)
                        .map(|a| &a["expected_native_goal"]),
                    routed_human: !human_original,
                    routed_host_access: routed_host_access && !human_original,
                    session_instructions: session.session_prompt.as_deref(),
                    standing_identity: standing_identity.as_ref(),
                    // Every Claude turn names its topic, so a worker can keep one
                    // native session per topic (for example the persistent console).
                    topic_id: claude_topic,
                    selection: turn_selection.as_ref(),
                    workspace: ((engine == ForegroundEngine::Claude && routed_host_access)
                        || matches!(engine, ForegroundEngine::Qwen | ForegroundEngine::MiniMax))
                        .then_some(session.cwd.as_path()),
                    output_directory: output_workspace.as_ref().map(|w| w.out_dir.as_path()),
                    selected_profile: selected_profile.as_ref(),
                    history_seed: history_seed.as_ref(),
                    continuity_seed: continuity_start.as_ref(),
                    continuity_history: continuity.as_ref().is_some_and(|s| s.history),
                    interruption: interruption.as_ref(),
                    project_checkpoint: project_checkpoint.as_deref(),
                    project_checkpoint_required: verified_checkpoint.as_ref().is_some_and(crate::store::ProjectStartup::is_selected),
                    relocation: relocation.as_ref(),
                    text: if let Some(command) = goal_resume_command.as_deref() {
                        command
                    } else if session_goal {
                        input.text.trim_end()
                    } else {
                        staged_packet.as_deref().unwrap_or(packet)
                    },
                    attachments: &request.attachments,
                    body: body.clone(),
                    cancel: &cancel,
                    shutdown: &app.shared.shutdown,
                    controller,
                    steering: steering.as_mut(),
                    resident: config.resident_worker.as_ref(),
                    progress: (engine == ForegroundEngine::Claude
                        && direct_original && routed_host_access
                        && input.target.chat_id > 0
                        && app.shared.config.telegram.enabled
                        && app.shared.config.telegram.use_message_drafts)
                        .then(|| WorkerProgress::telegram(&app.shared, input.target, local)),
                    acceptance: ((engine == ForegroundEngine::Claude || config.agy_cli || bounded_acp
                        || engine == ForegroundEngine::Muse)
                        && ((routed_host_access && (human_authored || quota_context.is_some() || ((config.agy_cli || bounded_acp
                            || engine == ForegroundEngine::Muse) && paired_work)))
                            || author.as_ref().is_some_and(|a| a["report_to_topic"] == true)))
                    .then_some(WorkerAcceptance {
                        shared: &app.shared, input: AcceptanceInput::Routed(input), local_turn: local, require_work: human_authored || quota_context.is_some(),
                    }),
                },
                |prepared| {
                    // A verified Muse lean start continues from the offered
                    // session, which it leaves as history.
                    let continued = prepared["lean_resume"]["previous_native_session"]
                        .as_str()
                        .filter(|_| engine == ForegroundEngine::Muse)
                        .or(prepared["native_session_id"].as_str());
                    // Same rule as the predecessor fence before preparation: a
                    // worker that never resumes starts a fresh native session
                    // every turn, so a new session id there is not a change.
                    if (engine == ForegroundEngine::Claude || resumable)
                        && predecessor.as_deref().is_some_and(|native| continued != Some(native))
                    {
                        session_changed = true;
                        return Ok(false);
                    }
                    if cancel.is_cancelled()
                        || input.recovered_claude_session.as_ref().is_some_and(|pinned| {
                            prepared["native_session_id"].as_str() != Some(pinned.as_str())
                        })
                        || quota_pin.is_some_and(|quota| {
                            continued!=quota["pinned_native_session"].as_str()
                            || explicit_quota_scope.is_some_and(|scope| prepared["native_session_scope"].as_str() != Some(scope))
                            || !quota_profile_matches(quota["profile"].as_str())
                        })
                        || (goal_control && !resume.is_empty() && !resume.iter().any(|prior| {
                            prepared["native_session_id"].as_str() == Some(prior.session_id.as_str())
                                && prepared["native_session_scope"].as_str() == Some(prior.scope.as_str())
                        }))
                    {
                        return Ok(false);
                    }
                    if engine == ForegroundEngine::Claude && !store.get_session(request.session_key)?
                        .is_some_and(|current| current.id == session.id && current.cwd == session.cwd && current.session_prompt == session.session_prompt)
                    {
                        return Ok(false);
                    }
                    if verified_checkpoint.as_ref().is_some_and(|startup| startup.is_selected()
                        && *startup != store.project_startup(input.target, cfg.entry(), input.human_id))
                    {
                        return Ok(false);
                    }
                    let evidence = crate::store::RoutedStartupEvidence {
                        claude_goal_resume: goal_resume.as_ref(),
                        output_anchor: output_anchor.as_ref(),
                        history: history_seed.as_ref(),
                        model_activation,
                        interruption: interruption.as_ref(),
                        project: verified_checkpoint.as_ref().map(|startup| (startup, cfg.entry())),
                        continuity: continuity.as_ref(),
                        joined: &joined.1,
                        ..Default::default()
                    };
                    exposed = match store.expose_routed_portable(input, local, &body, &prepared, routed_host_access, evidence) {
                        Ok(exposed) => exposed,
                        Err(error) if error.is::<crate::store::ClaudeContextUnavailable>() => {
                            quote_unavailable = true;
                            false
                        }
                        Err(error) if error.is::<crate::store::AgyProposalChanged>() => {
                            proposal_changed = true;
                            false
                        }
                        Err(error) => return Err(error),
                    };
                    Ok(exposed)
                },
            ).await;
            #[cfg(target_os = "linux")]
            if let Ok(outcome) = &result
                && let Some(attempt) = outcome["residentAttempt"].as_str()
            {
                resident_retirements.push(json!({
                    "residentAttempt":attempt,
                    "residentOutputCursor":outcome["residentOutputCursor"],
                    "residentSchema":outcome["residentSchema"],
                }));
            }
            if session_changed {
                return Ok(json!({"phase":"not_submitted","reason":"topic_native_session_unavailable"}));
            }
            if proposal_changed {
                return Ok(json!({"phase":"not_submitted","reason":crate::store::AGY_PROPOSAL_CHANGED}));
            }
            reaped_exposed_writer = exposed && result.is_err() && config.resident_worker.is_none();
            if result.as_ref().is_err_and(|error| error.is::<crate::store::ClaudeGoalResumeUnavailable>()) {
                return Ok(json!({"phase":"not_submitted","reason":"claude_goal_control_unavailable"}));
            }
            if !exposed && !cancel.is_cancelled()
                && (quote_unavailable || result.as_ref().is_err_and(|error| {
                    error.is::<crate::store::ClaudeContextUnavailable>()
                }))
            {
                return Ok(json!({"phase":"not_submitted","contextUnavailable":true}));
            }
            let mut outcome = result.inspect_err(|error| {
                tracing::warn!(local_turn=local, harness=engine.harness().name(), cause=%error, "Portable native turn failed");
            })?;
            if !cancel.is_cancelled() && missing_resume_scope(&outcome).is_some() {
                outcome["contextUnavailable"] = json!(true);
            }
            Ok(outcome)
        }
    }.await.unwrap_or_else(|error| {
        // Gateway's own account replaces the former null outcome: the store
        // derives stage and certainty from the retained exposure receipt.
        tracing::warn!(local_turn=local, harness=engine.harness().name(), cause=%error, "Routed portable turn failed inside Gateway");
        crate::interaction::delivery_failure::outcome("routed_turn", &error)
    });
    if let Some(task) = arbiter_deadline {
        task.abort();
    }
    if !crate::interaction::delivery_failure::failed(&outcome)
        && let Some(obj) = outcome.as_object_mut()
    {
        obj.remove("gatewayQuotaRecoveryProfile");
        obj.remove("gatewayHandoffQuotaProfile");
        if let Some(profile) = handoff_quota_profile
            && super::execution_status::claude_quota_profile_matches(
                &config.worker_command,
                Some(profile.as_str()),
            )
        {
            obj.insert("gatewayHandoffQuotaProfile".into(), json!(profile));
        }

        if let Some(profile) = quota_profile
            && match engine {
                ForegroundEngine::Muse | ForegroundEngine::Antigravity => {
                    super::execution_status::portable_quota_profile(engine, &config.worker_command)
                        .as_deref()
                        == Some(profile.as_str())
                }
                _ => super::execution_status::claude_quota_profile_matches(
                    &config.worker_command,
                    Some(profile.as_str()),
                ),
            }
        {
            obj.insert("gatewayQuotaRecoveryProfile".into(), json!(profile));
        }
    }
    let mut artifact_job = None;
    if let Some(workspace) = &output_workspace {
        if outcome["phase"] == "completed" {
            artifact_job = routed_artifact_job(app, input, workspace);
        }
        if std::fs::remove_dir(&workspace.out_dir).is_ok() {
            let _ = std::fs::remove_dir(&workspace.root);
        }
    }
    // A harness with no outbound controller (Muse, the Antigravity SDK, Goose)
    // manages its own goal with one final `/goal …` line in its reply.
    if outcome["phase"] == "completed"
        && routed_host_access
        && paired_work
        && !(engine == ForegroundEngine::Claude
            || config.agy_cli
            || matches!(engine, ForegroundEngine::Qwen | ForegroundEngine::MiniMax))
        && let Some((reply, arguments)) = outcome["text"]
            .as_str()
            .and_then(super::session_goal::reply_directive)
    {
        let shown = super::session_goal::apply_reply_directive(app, input, arguments)
            .await
            .ok()
            .flatten();
        outcome["text"] = json!(if reply.is_empty() {
            shown.unwrap_or_else(|| "Goal updated.".to_owned())
        } else {
            reply
        });
    }
    log_topic_continuation_failure(local, engine, &outcome);
    if human_authored {
        retain_complete_claude_reply(engine, &mut outcome);
    }
    let deliveries = store.finish_routed_portable(
        input,
        local,
        &outcome,
        Some(cfg.entry()),
        artifact_job.as_ref(),
    )?;
    if outcome["phase"] == "subscription_limited" {
        // A quota-failed local session request returns through the hold pass.
        app.shared.goal_recovery_wakeup.notify_one();
    }
    // The settled turn's stage (done, failed) on the human's original.
    super::acceptance_reactions::wake(&app.shared);
    // The writer of an uncertain original is provably gone: its original
    // stays uncertain and is never replayed, and the next distinct original
    // may resume the same native session instead of waiting for a recovery
    // that has nothing left to recover.
    if engine == ForegroundEngine::Claude
        && reaped_exposed_writer
        && !cancel.is_cancelled()
        && !app.shared.shutdown.is_cancelled()
        && crate::interaction::delivery_failure::failed(&outcome)
    {
        match store.reconcile_reaped_claude_writer(input, local) {
            Ok(true) => tracing::info!(
                local_turn = local,
                "Exited Claude worker reaped; its uncertain original is kept and the session continues"
            ),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(local_turn=local, cause=%error, "Exited Claude worker boundary unrecorded")
            }
        }
    }
    if !cancel.is_cancelled()
        && let Some(failure) = super::silence::portable_failure(&outcome)
    {
        super::silence::observe(
            &app.shared,
            input.target,
            &input.id,
            input.human_id,
            &format!("turn:{local}"),
            failure.as_deref(),
        );
    }
    // A visible handoff may have settled with a non-success state.
    let _ = super::topic_publications::recover_handoffs(app.shared.clone());
    if artifact_job.is_some() && super::artifact_outputs::recover(app.shared.clone()).is_err() {
        tracing::warn!("Generated file recovery remains pending");
    }
    if let Some(steering) = steering {
        steering.resolve(&outcome)?;
    }
    #[cfg(target_os = "linux")]
    if engine == ForegroundEngine::Claude
        && config.resident_worker.is_some()
        && human_authored
        && !forwarded
        && !super::routing::relayed(input)
        && !input.text.trim_start().starts_with('/')
        && crate::interaction::delivery_failure::failed(&outcome)
        && deliveries.is_empty()
        && !cancel.is_cancelled()
        && !app.shared.shutdown.is_cancelled()
    {
        // Reconcile an already finished native answer before advancing the
        // topic. The owner receipt path requires the retired broker's exact
        // original and the native terminal chain; it never submits input.
        match recover_claude_console(app, input.human_id, &input.id, "--console-terminal-receipt")
            .await
        {
            Ok(_) => return Ok(()),
            Err(error) => {
                tracing::debug!(local_turn=local, cause=%error, "No exact Claude terminal receipt for automatic recovery")
            }
        }
    }
    #[cfg(target_os = "linux")]
    let handoff_reconciled = engine == ForegroundEngine::Claude
        && config.resident_worker.is_some()
        && outcome["phase"] == "uncertain"
        && !cancel.is_cancelled()
        && !app.shared.shutdown.is_cancelled()
        && reconcile_retired_handoff(app, input.human_id, &input.id).await;
    #[cfg(not(target_os = "linux"))]
    let handoff_reconciled = false;
    if !handoff_reconciled {
        notice_routed_outcome(app, input, local, human_authored, direct_original)?;
    }
    super::topic_publications::wake(app.shared.clone(), input.target);
    super::routing::publish_results(app, input.human_id, deliveries);
    super::goals::continue_gateway_goal(app, input, &outcome);
    // Keep the independent broker available through canonical settlement.
    // If Gateway vanishes before that transaction, its successor still has
    // the original socket and durable terminal frames to reconcile.
    #[cfg(target_os = "linux")]
    if let Some(config) = &config.resident_worker {
        for receipt in resident_retirements {
            if resident::release_settled(config, &input.id, &receipt)
                .await
                .is_err()
            {
                tracing::warn!("The settled resident worker still needs retirement");
            }
        }
    }
    Ok(())
}

fn log_topic_continuation_failure(local_turn: i64, engine: ForegroundEngine, outcome: &Value) {
    if outcome["phase"] == "not_submitted"
        && let Some(reason) = outcome["reason"]
            .as_str()
            .filter(|reason| super::routing::is_native_session_unavailable(reason))
    {
        tracing::warn!(
            local_turn,
            harness = engine.harness().name(),
            reason,
            "Topic session could not be resumed; input was not submitted"
        );
    }
}

/// An original or late packet that exists only in DaimonApp has no Telegram
/// message to answer. When its automatic delivery stops, the conversation it
/// came from says so, once.
fn notice_stopped_without_telegram(
    app: &super::App,
    input: &crate::interaction::Instruction,
    local: i64,
    human_authored: bool,
) -> Result<()> {
    let store = &app.shared.store;
    if store.original_delivery_stopped(&input.id)?
        && (human_authored
            || store
                .interaction_author(&input.id, input.human_id)?
                .is_some_and(|author| author["kind"] == crate::store::LATE_AUTHOR))
        && let Some(instruction) = store
            .interaction_instruction(&input.id, input.human_id)?
            .filter(|instruction| instruction.local_turn == Some(local))
        && let Some(record) = store.original_delivery_failure(&input.id, input.human_id)?
    {
        super::routing::notice_delivery_failure(app.shared.clone(), &instruction, &record);
    }
    Ok(())
}

fn notice_routed_outcome(
    app: &super::App,
    input: &crate::interaction::Instruction,
    local: i64,
    human_authored: bool,
    direct_original: bool,
) -> Result<()> {
    let store = &app.shared.store;
    if input.origin.message_id.is_none() {
        return notice_stopped_without_telegram(app, input, local, human_authored);
    }
    if let Some(instruction) = store.interaction_instruction(&input.id, input.human_id)? {
        if human_authored
            && instruction.local_turn == Some(local)
            && let Some(reason) = store
                .retained_portable_preparation_failure(&input.id, input.human_id)?
                .as_deref()
                .filter(|reason| super::routing::is_native_session_unavailable(reason))
        {
            super::routing::notice_native_session_unavailable(
                app.shared.clone(),
                &instruction,
                local,
                reason,
            );
        } else if human_authored
            && instruction.local_turn == Some(local)
            && let Some(reason) = store
                .retained_portable_preparation_failure(&input.id, input.human_id)?
                .filter(|reason| super::routing::held_original_notice(reason, false).is_some())
        {
            super::routing::notice_held_original(app.shared.clone(), &instruction, &reason);
        } else if human_authored
            && instruction.context_unavailable
            && instruction.phase == crate::interaction::TransportPhase::RetainedUnsent
        {
            super::routing::notice_context_unavailable(
                app.shared.clone(),
                input.origin.clone(),
                input.id.clone(),
                input.human_id,
                local,
            );
        } else if human_authored
            && instruction.goal_control_unavailable
            && instruction.phase == crate::interaction::TransportPhase::RetainedUnsent
        {
            super::routing::notice_goal_control_unavailable(
                app.shared.clone(),
                &instruction,
                local,
            );
        } else if human_authored && instruction.native_tool_declined {
            super::routing::notice_native_tool_declined(app.shared.clone(), &instruction, local);
        } else if human_authored
            && let Some(limit) = instruction.subscription_limit.clone()
            && (!direct_original
                || !store.claude_quota_notice_retained(
                    input.target_session,
                    input.human_id,
                    &limit,
                )?)
        {
            match input
                .target_execution
                .as_ref()
                .map(|selected| selected.harness)
            {
                // Claude keeps its own subscription notice.
                None | Some(Harness::Claude) => {
                    let refused = instruction.phase == crate::interaction::TransportPhase::Rejected;
                    super::routing::notice(
                        app.shared.clone(),
                        input.origin.clone(),
                        if refused {
                            limit.refusal_message()
                        } else {
                            limit.message()
                        },
                    );
                }
                // Every other provider names itself in the human's language.
                // Muse and agy continue by themselves only after a bound
                // refusal before work in a topic the owner selected.
                Some(harness) => {
                    let resumes = match app.shared.config.interaction.as_ref() {
                        Some(base) => matches!(
                            store.quota_continuation(
                                &store.interaction_profile(base)?,
                                &instruction.id,
                                input.human_id,
                            )?,
                            crate::store::QuotaContinuation::Armed
                                | crate::store::QuotaContinuation::Running
                        ),
                        None => false,
                    };
                    super::routing::notice_provider_quota(
                        app.shared.clone(),
                        &instruction,
                        harness,
                        &limit,
                        resumes,
                    );
                }
            }
        } else if human_authored
            && direct_original
            && let Some((harness, resets)) =
                store.provider_exhaustion_of(&input.id, input.human_id)?
        {
            // The topic's own provider has no room: say so once with the
            // reset. The original stays with this provider; it is never
            // answered through another one.
            super::routing::notice_provider_exhausted(
                app.shared.clone(),
                &instruction,
                harness,
                resets,
            );
        } else if human_authored
            && instruction.local_turn == Some(local)
            && let Some(record) = store.original_delivery_failure(&input.id, input.human_id)?
            && record["local_turn"] == local
        {
            // Gateway's own failure: say what happened and what happens next.
            super::routing::notice_delivery_failure(app.shared.clone(), &instruction, &record);
        } else if instruction.local_turn == Some(local)
            && store.original_delivery_stopped(&input.id)?
            && store
                .interaction_author(&input.id, input.human_id)?
                .is_some_and(|author| author["kind"] == crate::store::LATE_AUTHOR)
            && let Some(record) = store.original_delivery_failure(&input.id, input.human_id)?
        {
            // The packet that carried the human's late messages is held too.
            super::routing::notice_delivery_failure(app.shared.clone(), &instruction, &record);
        }
    }
    Ok(())
}

/// A quota refusal armed for its continuation, then a dispatch error: the human
/// is told that the task goes on by itself. When the continuation is withdrawn
/// they are told that too, once, and nothing after a later message of theirs.
#[cfg(test)]
#[tokio::test]
async fn a_withdrawn_quota_continuation_is_told_to_whom_it_was_promised() -> Result<()> {
    use crate::models::{SessionKey, TurnRequest};
    use crate::store::QuotaContinuation;
    use rusqlite::params;
    for superseded in [false, true] {
        let (mut app, db) = super::tests::sample_app();
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: crate::interaction::InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,"claude_quota_resume_topics":[7],
            "targets":[{"topic_id":7,"name":"Design","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
        }))?;
        Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(cfg.clone());
        let store = &app.shared.store;
        let key = SessionKey::new(100, Some(7));
        let session = store
            .ensure_session(key, 100, &app.shared.session_defaults)?
            .id;
        let sql = rusqlite::Connection::open(db.path())?;
        sql.busy_timeout(std::time::Duration::from_secs(5))?;
        sql.execute(
            "INSERT OR REPLACE INTO bot_state(key,value)
             VALUES('telegram_identity',?1),('stop_input_epoch:41','initial')",
            [json!({"id":123}).to_string()],
        )?;
        let update = |id: i64| -> Result<()> {
            let raw = json!({"update_id":id,"direct_human_text":true,"message":{
                "date":0,"message_id":id,"message_thread_id":7,
                "from":{"id":100,"is_bot":false,"first_name":"Human"},
                "chat":{"id":100,"type":"supergroup"},"text":"Synthetic"}});
            sql.execute(
                "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
                 SELECT ?1,?2,'processing',instance_id,?3 FROM app_instance_lock WHERE key='main'",
                params![id, raw.to_string(), chrono::Utc::now().to_rfc3339()],
            )?;
            Ok(())
        };
        update(41)?;
        let source = crate::interaction::SourceInput {
            channel: "telegram:123".into(),
            event_id: "41".into(),
            update_id: Some(41),
            human_id: 100,
            target_sessions: vec![session],
            origin: crate::interaction::ReturnRoute {
                chat_id: 100,
                thread_id: 7,
                message_id: Some(41),
            },
            text: "Synthetic".into(),
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
        };
        let (_, worker) = cfg.portable_route(key).unwrap();
        let (input, _) = store.interaction_admit_portable_topic(
            &source,
            key,
            (ForegroundEngine::Claude, &worker.transport.source, false),
            None,
        )?;
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: "Synthetic".into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let (local, _) = store.begin_routed_portable(&input, &request)?.unwrap();
        let native = "2490f942-7224-4221-8985-1219a0ae42f8";
        assert!(store.expose_routed_portable(
            &input,
            local,
            &json!({"beingRef":being,"embodimentId":"embodiment:fixture","incarnationId":"current"}),
            &json!({"native_session_id":native,"native_session_scope":"a".repeat(64)}),
            false,
            Default::default(),
        )?);
        sql.execute(
            "UPDATE turns SET resident_attempt='attempt-1' WHERE id=?1",
            [local],
        )?;
        let reset = chrono::Utc::now().timestamp() + 600;
        store.finish_routed_portable(
            &input,
            local,
            &json!({"phase":"subscription_limited","limit":{"window":"seven_day","resets_at":reset},
                "terminalObserved":true,"workObserved":false,"quotaResumeBound":true,
                "steerSubmitted":[],"gatewayQuotaRecoveryProfile":"selected-profile","sessionId":native}),
            None,
            None,
        )?;
        // Without a Telegram message to answer, so that nothing leaves the test.
        sql.execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.origin.message_id',NULL) WHERE id=?1",
            [&input.id],
        )?;
        let told = || -> Result<Vec<String>> {
            let mut rows = sql.prepare(
                "SELECT json_extract(details_json,'$.text') FROM audit_log
                 WHERE action='canonical_routing_notice' AND json_extract(details_json,'$.visible')=1
                 ORDER BY id",
            )?;
            Ok(rows
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        };
        let text = |kind: &str| {
            let spanish = super::routing::human_spanish(&app.shared);
            crate::interaction::delivery_failure::human_text(spanish, "Design", kind, None)
        };
        super::routing::failure(app.shared.clone(), &input.id, 100, "disk I/O error");
        super::routing::notice_ended_quota_continuations(&app.shared, 100)?;
        assert_eq!(told()?, [text("quota_continues")]);
        if superseded {
            update(44)?;
        } else {
            // Four probes after the reset found no capacity.
            sql.execute(
                "UPDATE interaction_instructions SET doc=json_set(doc,
                   '$.subscription_limit.resets_at',?2,'$.quota_recovery.probes',4) WHERE id=?1",
                params![input.id, reset - 700],
            )?;
        }
        assert_eq!(
            store.quota_continuation(&cfg, &input.id, 100)?,
            if superseded {
                QuotaContinuation::Superseded
            } else {
                QuotaContinuation::Ended
            }
        );
        super::routing::notice_ended_quota_continuations(&app.shared, 100)?;
        super::routing::notice_ended_quota_continuations(&app.shared, 100)?;
        let mut expected = vec![text("quota_continues")];
        if !superseded {
            expected.push(text("quota_continuation_ended"));
        }
        assert_eq!(told()?, expected);
        assert!(store.quota_continuations_told()?.is_empty());
    }
    Ok(())
}

/// A late packet of messages written only in DaimonApp: after six refusals the
/// web conversation they came from says once that the delivery stopped, without
/// any Telegram message, and a turn that completes there brings it back.
#[cfg(test)]
#[tokio::test]
async fn a_stopped_web_only_packet_is_told_once_where_it_was_written() -> Result<()> {
    use crate::models::{SessionKey, TurnRequest};
    use rusqlite::params;
    let (mut app, db) = super::tests::sample_app();
    let being = format!("dm:being:v1:{}", "A".repeat(43));
    let cfg: crate::interaction::InteractionConfig = serde_json::from_value(json!({
        "human_id":100,"chat_id":100,"topic_id":1,
        "targets":[{"topic_id":7,"name":"Design","harness":"claude"}],
        "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
            "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}}}
    }))?;
    Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(cfg.clone());
    let store = &app.shared.store;
    let defaults = &app.shared.session_defaults;
    let entry = store.ensure_session(SessionKey::new(100, Some(1)), 100, defaults)?;
    let key = SessionKey::new(100, Some(7));
    let session = store.ensure_session(key, 100, defaults)?.id;
    let sql = rusqlite::Connection::open(db.path())?;
    sql.busy_timeout(std::time::Duration::from_secs(5))?;
    sql.execute(
        "INSERT INTO interaction_sources(id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
         VALUES('web-original',100,'conversation','web-input',100,1,?1,'2026-12-06T21:12:00Z')",
        [json!({"text":"Synthetic"}).to_string()],
    )?;
    sql.execute(
        "INSERT INTO conversation_inputs(id,human_id,session_id,native_thread,phase,doc,instance_id,created_at)
         VALUES('web-input',100,?1,'entry-thread','queued',?2,'test','2026-12-06T21:12:00Z')",
        params![session, json!({"paired_actor":true}).to_string()],
    )?;
    sql.execute(
        "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
         VALUES('web-instruction','web-original',?1,1,'retained_unsent',?2,'test')",
        params![session, json!({"text":"Synthetic"}).to_string()],
    )?;
    let window = crate::store::LateWindow {
        since: None,
        before: "2100-01-01T00:00:00+00:00",
    };
    let header = crate::store::LateHeader {
        spanish: false,
        human: None,
    };
    let (packet, _) = store
        .claim_late_packet(&cfg, key, window, header, "automatic")?
        .context("packet")?;
    assert_eq!(packet.origin.message_id, None);

    let refuse = || -> Result<()> {
        // Every dispatch binds the admission epoch before the turn begins.
        store.interaction_bind_epoch(&packet.id, 100, &store.stop_admission_epoch(key)?)?;
        let input = store.interaction_instruction(&packet.id, 100)?.unwrap();
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: input.text.clone(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let (local, _) = store.begin_routed_portable(&input, &request)?.unwrap();
        sql.execute(
            "UPDATE turns SET native_thread_id='native-1',execution_native_scope='scope',resident_attempt=?2 WHERE id=?1",
            params![local, format!("attempt-{local}")],
        )?;
        sql.execute(
            "UPDATE interaction_instructions SET phase='submitting',
               doc=json_set(doc,'$.phase','submitting','$.native_thread','native-1') WHERE id=?1",
            [&packet.id],
        )?;
        let input = store.interaction_instruction(&packet.id, 100)?.unwrap();
        store.finish_routed_portable(
            &input,
            local,
            &json!({"phase":"not_submitted","reason":"gateway_submission_not_recorded"}),
            None,
            None,
        )?;
        // Twice: a repeated settlement adds nothing.
        notice_routed_outcome(&app, &input, local, false, false)?;
        notice_routed_outcome(&app, &input, local, false, false)
    };
    // What the web conversation of origin reads.
    let told = || -> Result<Vec<String>> {
        let mut rows = sql.prepare(
            "SELECT json_extract(details_json,'$.text') FROM audit_log
             WHERE action='canonical_routing_notice' AND json_extract(details_json,'$.visible')=1
               AND json_extract(details_json,'$.origin.chat_id')=?1
               AND json_extract(details_json,'$.origin.thread_id')=?2",
        )?;
        Ok(rows
            .query_map(params![entry.key.chat_id, entry.key.thread_id], |row| {
                row.get(0)
            })?
            .collect::<rusqlite::Result<_>>()?)
    };
    for attempt in 1..=6 {
        refuse()?;
        assert_eq!(told()?.len(), usize::from(attempt == 6), "{attempt}");
        assert_eq!(
            store.late_packets_unsent(100)?.is_empty(),
            attempt == 6,
            "{attempt}"
        );
        if attempt < 6 {
            assert!(store.late_packet_requeue(&packet.id, 100)?);
        }
    }
    let expected = crate::interaction::delivery_failure::human_text(
        super::routing::human_spanish(&app.shared),
        "Design",
        "delivery_stopped",
        None,
    );
    assert_eq!(told()?, [expected]);

    // Another turn of the session completes: the packet is due again and the
    // loop's requeue takes it, with nothing more to tell.
    let request = TurnRequest {
        session_key: key,
        from_user_id: 100,
        prompt: "Synthetic".into(),
        runtime_instructions: None,
        attachments: vec![],
        review_mode: None,
        override_search_mode: None,
    };
    let other = store.record_turn_started(session, &request)?;
    store.record_turn_finished(other, "completed", None)?;
    assert_eq!(store.late_packets_unsent(100)?, [(packet.id.clone(), key)]);
    assert!(store.late_packet_requeue(&packet.id, 100)?);
    refuse()?;
    assert_eq!(store.late_packets_unsent(100)?.len(), 1);
    assert_eq!(told()?.len(), 1);
    Ok(())
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn claude_start_forwards_topic_model_and_effort() {
    let root = tempfile::tempdir().unwrap();
    let worker = root.path().join("worker.py");
    let captured = root.path().join("start.json");
    std::fs::write(
        &worker,
        r#"
import json, sys
first = json.loads(sys.stdin.readline())
open(sys.argv[1], "w").write(json.dumps(first))
ids = {key: first[key] for key in ("schema", "inputId", "sessionId")}
assert "handoffAcknowledgement" not in first
print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="not_submitted", reason="fixture"))), flush=True)
"#,
    )
    .unwrap();
    let command = vec![
        "/usr/bin/python3".to_owned(),
        worker.display().to_string(),
        captured.display().to_string(),
    ];
    let id = uuid::Uuid::new_v4().to_string();
    let session = uuid::Uuid::new_v4().to_string();
    for selection in [
        None,
        Some(json!({"model":"claude-fable-5-2","effort":"high"})),
    ] {
        let cancel = tokio_util::sync::CancellationToken::new();
        let shutdown = tokio_util::sync::CancellationToken::new();
        let mut committed = false;
        let outcome = execute_worker(
            &command,
            ForegroundEngine::Claude,
            WorkerTurn {
                id: &id,
                session: &session,
                resume: &[],
                acp_topic: None,
                bounded_acp_resume: None,
                human_original: true,
                native_goal_command: false,
                native_goal_rearm: None,
                routed_human: false,
                routed_host_access: false,
                session_instructions: None,
                standing_identity: None,
                workspace: None,
                topic_id: None,
                selection: selection.as_ref(),
                selected_profile: None,
                output_directory: None,
                history_seed: None,
                continuity_seed: None,
                continuity_history: false,
                interruption: None,
                project_checkpoint: None,
                project_checkpoint_required: false,
                relocation: None,
                text: "Ordinary input",
                attachments: &[],
                body: json!({}),
                cancel: &cancel,
                shutdown: &shutdown,
                controller: None,
                steering: None,
                acceptance: None,
                progress: None,
                resident: None,
            },
            |_| {
                committed = true;
                Ok(true)
            },
        )
        .await;
        assert!(!committed);
        assert_eq!(outcome.unwrap()["phase"], "not_submitted");
        let start: Value = serde_json::from_slice(&std::fs::read(&captured).unwrap()).unwrap();
        assert_eq!(start.get("selection"), selection.as_ref());
    }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn claude_start_carries_the_continuity_seed_beside_the_unchanged_identity() {
    let root = tempfile::tempdir().unwrap();
    let worker = root.path().join("worker.py");
    let captured = root.path().join("start.json");
    std::fs::write(
        &worker,
        r#"
import json, sys
first = json.loads(sys.stdin.readline())
open(sys.argv[1], "w").write(json.dumps(first))
ids = {key: first[key] for key in ("schema", "inputId", "sessionId")}
print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="not_submitted", reason="fixture"))), flush=True)
"#,
    )
    .unwrap();
    let command = vec![
        "/usr/bin/python3".to_owned(),
        worker.display().to_string(),
        captured.display().to_string(),
    ];
    let id = uuid::Uuid::new_v4().to_string();
    let session = uuid::Uuid::new_v4().to_string();
    let identity = crate::identity_prompt::StandingIdentity {
        text: "fixture standing identity".to_owned(),
        identity_first: true,
    };
    let seed = json!({"migrationId":"018f0c7e-0000-7000-8000-00000000c0de",
        "sha256":"0".repeat(64),"text":"Observer summary."});
    for (seed, goal) in [(None, false), (Some(&seed), false), (Some(&seed), true)] {
        let cancel = tokio_util::sync::CancellationToken::new();
        let shutdown = tokio_util::sync::CancellationToken::new();
        let _ = std::fs::remove_file(&captured);
        let outcome = execute_worker(
            &command,
            ForegroundEngine::Claude,
            WorkerTurn {
                id: &id,
                session: &session,
                resume: &[],
                acp_topic: None,
                bounded_acp_resume: None,
                human_original: true,
                native_goal_command: goal,
                native_goal_rearm: None,
                routed_human: false,
                routed_host_access: false,
                session_instructions: None,
                standing_identity: Some(&identity),
                workspace: None,
                topic_id: Some(79),
                selection: None,
                selected_profile: None,
                output_directory: None,
                history_seed: None,
                continuity_seed: seed,
                continuity_history: false,
                interruption: None,
                project_checkpoint: None,
                project_checkpoint_required: false,
                relocation: None,
                text: if goal {
                    "/goal finish"
                } else {
                    "Ordinary input"
                },
                attachments: &[],
                body: json!({}),
                cancel: &cancel,
                shutdown: &shutdown,
                controller: None,
                steering: None,
                acceptance: None,
                progress: None,
                resident: None,
            },
            |_| Ok(true),
        )
        .await;
        if goal {
            // A native goal command never carries the block.
            assert!(outcome.is_err());
            assert!(!captured.exists());
            continue;
        }
        assert_eq!(outcome.unwrap()["phase"], "not_submitted");
        let start: Value = serde_json::from_slice(&std::fs::read(&captured).unwrap()).unwrap();
        assert_eq!(start.get("continuitySeed"), seed);
        // The block never replaces the original or the standing identity.
        assert_eq!(start["text"], "Ordinary input");
        assert_eq!(start["standingIdentity"], "fixture standing identity");
        assert_eq!(start["standingIdentityFirst"], true);
        assert_eq!(start["topicId"], "79");
    }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn claude_start_names_the_exact_workspace_relocation() {
    let root = tempfile::tempdir().unwrap();
    let worker = root.path().join("worker.py");
    let captured = root.path().join("start.json");
    std::fs::write(
        &worker,
        r#"
import json, sys
first = json.loads(sys.stdin.readline())
open(sys.argv[1], "w").write(json.dumps(first))
ids = {key: first[key] for key in ("schema", "inputId", "sessionId")}
print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="not_submitted", reason="fixture"))), flush=True)
"#,
    )
    .unwrap();
    let command = vec![
        "/usr/bin/python3".to_owned(),
        worker.display().to_string(),
        captured.display().to_string(),
    ];
    let id = uuid::Uuid::new_v4().to_string();
    let session = uuid::Uuid::new_v4().to_string();
    let native = uuid::Uuid::new_v4().to_string();
    let resume = [crate::store::ClaudeContinuation {
        session_id: native.clone(),
        scope: "a".repeat(64),
        quota_boundary: false,
    }];
    let relocation = crate::store::WorkspaceRelocation {
        migration_id: uuid::Uuid::new_v4().to_string(),
        session_id: native.clone(),
        from: root.path().join("shared checkout"),
    };
    let new = root.path().join("Design--1-2");
    for workspace in [Some(new.as_path()), None] {
        let cancel = tokio_util::sync::CancellationToken::new();
        let shutdown = tokio_util::sync::CancellationToken::new();
        let outcome = execute_worker(
            &command,
            ForegroundEngine::Claude,
            WorkerTurn {
                id: &id,
                session: &session,
                resume: &resume,
                acp_topic: None,
                bounded_acp_resume: None,
                human_original: false,
                native_goal_command: false,
                native_goal_rearm: None,
                routed_human: true,
                routed_host_access: true,
                session_instructions: None,
                standing_identity: None,
                workspace,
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
                relocation: Some(&relocation),
                text: "Ordinary input",
                attachments: &[],
                body: json!({}),
                cancel: &cancel,
                shutdown: &shutdown,
                controller: None,
                steering: None,
                acceptance: None,
                progress: None,
                resident: None,
            },
            |_| Ok(true),
        )
        .await;
        if workspace.is_none() {
            assert!(
                outcome.is_err(),
                "a relocation needs its selected workspace"
            );
            continue;
        }
        assert_eq!(outcome.unwrap()["phase"], "not_submitted");
        let start: Value = serde_json::from_slice(&std::fs::read(&captured).unwrap()).unwrap();
        assert_eq!(start["workspace"], json!(new));
        assert_eq!(start["resume"]["sessionId"], json!(native));
        assert_eq!(
            start["relocation"],
            json!({"sessionId": native, "from": root.path().join("shared checkout")})
        );
    }
}
