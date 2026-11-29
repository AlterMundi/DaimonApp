//! Optional, topic-selected reading of a foreground original.

const MAX_ORIGINAL_BYTES: usize = 16 * 1024;
const MAX_READING_BYTES: usize = 4 * 1024;
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(65);

use super::{AppShared, QueuedTurn};
use crate::codex::{
    CodexSteerError, CodexSteerRequest, NativeAttributedContext, SteerInputAdmission,
};
use crate::models::SessionKey;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

pub(super) struct Reading {
    reader: PathBuf,
    source: Source,
    human: i64,
    admission_epoch: String,
}

enum Source {
    Routed(String),
    Conversation(String),
    PairedUpdate(i64),
}

pub(super) fn selected_topics() -> &'static [i64] {
    static TOPICS: std::sync::OnceLock<Vec<i64>> = std::sync::OnceLock::new();
    TOPICS.get_or_init(|| {
        let Ok(value) = std::env::var("DAIMON_FOUNDATION_READER_TOPICS") else {
            return vec![];
        };
        if value.is_empty()
            || value.len() > 160
            || value.split(',').count() > 8
            || !["DAIMON_FOUNDATION_READER", "MONK_STATE"]
                .iter()
                .all(|name| {
                    std::env::var_os(name).is_some_and(|path| PathBuf::from(path).is_absolute())
                })
        {
            return vec![];
        }
        value
            .split(',')
            .map(|id| id.parse::<i64>().ok().filter(|id| *id > 0))
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default()
    })
}

fn topic_selected(local_session: i64) -> bool {
    selected_topics().contains(&local_session)
}

pub(super) fn wake_settled(
    shared: &Arc<AppShared>,
    key: SessionKey,
    session: i64,
    local: i64,
    epoch: &str,
) {
    if topic_selected(session)
        && shared
            .store
            .foundation_publication_ready(local, epoch)
            .unwrap_or(false)
    {
        super::topic_publications::wake(shared.clone(), key);
    }
}

/// Called only on a newly admitted owned Codex turn. Configuration is opt-in
/// per internal topic row and has no effect on the native start path.
pub(super) fn selected(
    local_session: i64,
    queued: &QueuedTurn,
    direct_parent: bool,
) -> Option<Reading> {
    if !topic_selected(local_session)
        || !PathBuf::from(std::env::var_os("MONK_STATE")?).is_absolute()
    {
        return None;
    }
    let reader = PathBuf::from(std::env::var_os("DAIMON_FOUNDATION_READER")?);
    if !reader.is_absolute() {
        return None;
    }
    let source = if let Some(id) = &queued.interaction {
        Source::Routed(id.clone())
    } else if let Some(id) = &queued.conversation_input {
        Source::Conversation(id.clone())
    } else if direct_parent {
        Source::PairedUpdate(queued.update_id?)
    } else {
        return None;
    };
    Some(Reading {
        reader,
        source,
        human: queued.request.from_user_id,
        admission_epoch: queued.admission_epoch.clone(),
    })
}

fn owned_text(
    shared: &AppShared,
    key: SessionKey,
    source: Source,
    human: i64,
    local_turn: i64,
    native_turn: &str,
) -> Option<String> {
    if shared.store.topic_publication_owner(key).ok().flatten() != Some(human) {
        return None;
    }
    let original = match source {
        Source::Routed(id) => {
            let input = shared.store.interaction_source(&id, human).ok()?;
            if input.tribu_source.is_some()
                || !(input.channel.starts_with("telegram:")
                    || input.channel == "conversation"
                    || (input.channel == "local-session"
                        && shared.store.interaction_author(&id, human).ok().flatten()?["kind"]
                            == "session_request"))
            {
                return None;
            }
            input.text
        }
        Source::Conversation(id) => {
            let input = shared.store.conversation_input_read(human, key, &id).ok()?;
            if !input.paired_actor || input.tribu_source.is_some() || input.retired {
                return None;
            }
            input.text
        }
        Source::PairedUpdate(update_id) => {
            let instruction = shared
                .store
                .interaction_dependency_inputs(local_turn, human)
                .ok()?
                .into_iter()
                .find(|instruction| {
                    instruction.native_turn.as_deref() == Some(native_turn)
                        && instruction.phase == crate::interaction::TransportPhase::Accepted
                        && instruction.local_turn == Some(local_turn)
                        && shared
                            .store
                            .interaction_source(&instruction.id, human)
                            .is_ok_and(|input| {
                                input.update_id == Some(update_id)
                                    && input.channel.starts_with("telegram:")
                            })
                })?;
            shared
                .store
                .interaction_source(&instruction.id, human)
                .ok()?
                .text
        }
    };
    let text = original.trim_start();
    (!text.is_empty() && !text.starts_with('/') && original.len() <= MAX_ORIGINAL_BYTES)
        .then_some(original)
}

pub(super) fn beside_turn(
    reading: Reading,
    shared: Arc<AppShared>,
    key: SessionKey,
    local_turn: i64,
    native_turn: String,
    sender: mpsc::UnboundedSender<CodexSteerRequest>,
) {
    static READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
    tokio::spawn(async move {
        let Ok(_permit) = READERS.try_acquire() else {
            tracing::warn!(local_turn, "Optional foundation reader capacity exhausted");
            return;
        };
        let store = shared.clone();
        let human = reading.human;
        let source = reading.source;
        let epoch = reading.admission_epoch;
        let reader_turn = native_turn.clone();
        let reader_epoch = epoch.clone();
        let Ok(Some(original)) = tokio::task::spawn_blocking(move || {
            if !store
                .store
                .foundation_turn_eligible(
                    key,
                    human,
                    local_turn,
                    &reader_turn,
                    &reader_epoch,
                    "running",
                )
                .ok()?
            {
                return None;
            }
            owned_text(&store, key, source, human, local_turn, &reader_turn)
        })
        .await
        else {
            return;
        };
        let text = match run(&reading.reader, &original, &shared.shutdown).await {
            Ok(Some(text)) => text,
            Ok(None) => return,
            Err(reason) => {
                let _ = shared.store.audit(
                    None,
                    "foundation_reading_failed",
                    serde_json::json!({"local_turn": local_turn, "reason": reason}),
                );
                return;
            }
        };
        let current = shared.clone();
        let admission_epoch = epoch.clone();
        let admission_turn = native_turn.clone();
        let admission = move || {
            anyhow::ensure!(
                current.store.foundation_turn_eligible(
                    key,
                    human,
                    local_turn,
                    &admission_turn,
                    &admission_epoch,
                    "running"
                )?,
                "Foundation reading is outside the current turn admission"
            );
            Ok(())
        };
        let (response, received) = oneshot::channel();
        let sent = sender.send(CodexSteerRequest {
            attributed_context: Some(NativeAttributedContext {
                expected_turn_id: native_turn.clone(),
                text: text.clone(),
            }),
            tool_output: None,
            observation: None,
            images: Vec::new(),
            admission_check: Some(SteerInputAdmission::Sync(Arc::new(admission))),
            text: String::new(),
            client_message_id: None,
            goal: None,
            response,
        });
        if sent.is_ok() {
            match tokio::time::timeout(std::time::Duration::from_secs(5), received).await {
                Ok(Ok(Ok(Some(_)))) => return,
                Ok(Ok(Err(CodexSteerError::Rejected(_)))) => (),
                _ => {
                    let _ = shared.store.audit(
                        None,
                        "foundation_reading_unconfirmed",
                        serde_json::json!({"local_turn": local_turn, "native_turn": native_turn}),
                    );
                    return;
                }
            }
        }
        if shared.shutdown.is_cancelled() {
            return;
        }
        let note = format!("**Foundation Monk**\n\n{text}");
        match shared.store.foundation_publication_notice(
            local_turn,
            key,
            human,
            &native_turn,
            &epoch,
            &note,
        ) {
            Ok(true) => super::topic_publications::wake(shared, key),
            Ok(false) => (),
            Err(_) => tracing::warn!(local_turn, "Foundation reading could not be retained"),
        }
    });
}

#[cfg(unix)]
async fn run(
    reader: &std::path::Path,
    original: &str,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Option<String>, &'static str> {
    use std::process::Stdio;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::process::Command;

    let read = async {
        let mut command = Command::new(reader);
        command
            .arg("prelude")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command.process_group(0);
        let mut child = command.spawn().map_err(|_| "launch_failed")?;
        let _group = super::foreground::OwnedProcessGroup(child.id().ok_or("launch_failed")?);
        let mut stdin = child.stdin.take().ok_or("pipe_failed")?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or("pipe_failed")?
            .take((MAX_READING_BYTES + 1) as u64);
        let mut bytes = Vec::new();
        tokio::try_join!(
            async {
                stdin.write_all(original.as_bytes()).await?;
                drop(stdin);
                Ok(())
            },
            stdout.read_to_end(&mut bytes),
        )
        .map_err(|_| "pipe_failed")?;
        if bytes.len() > MAX_READING_BYTES {
            return Err("output_too_large");
        }
        if !child.wait().await.map_err(|_| "process_failed")?.success() {
            return Err("process_failed");
        }
        let reading = String::from_utf8(bytes).map_err(|_| "invalid_output")?;
        let reading = reading.trim();
        if reading.contains('\0') {
            return Err("invalid_output");
        }
        Ok((!reading.is_empty()).then(|| reading.to_owned()))
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Ok(None),
        result = tokio::time::timeout(DEADLINE, read) => result.map_err(|_| "deadline_exceeded")?,
    }
}

#[cfg(not(unix))]
async fn run(
    _reader: &std::path::Path,
    _original: &str,
    _cancel: &tokio_util::sync::CancellationToken,
) -> Result<Option<String>, &'static str> {
    Err("unsupported_host")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn foundation_reading_preserves_original_and_omits_unusable_results() {
        let root = tempfile::tempdir().unwrap();
        let reader = root.path().join("reader");
        let cancel = CancellationToken::new();
        for (body, expected) in [
            ("test \"$1\" = prelude && /bin/cat", Some("Original ñ\n")),
            ("printf 'failure'; exit 1", None),
            ("printf '\\000'", None),
            ("/usr/bin/head -c 4097 /dev/zero", None),
            (":", None),
        ] {
            std::fs::write(&reader, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&reader, std::fs::Permissions::from_mode(0o700)).unwrap();
            let reading = run(&reader, "Original ñ\n", &cancel).await.ok().flatten();
            assert_eq!(reading.as_deref(), expected.map(str::trim),);
        }
        cancel.cancel();
        assert!(run(&reader, "Original", &cancel).await.unwrap().is_none());
    }
}
