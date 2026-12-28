//! The sender's side of the new engine's local door (#1694,
//! docs/core-rewrite-entry.md): one request, one answer, over the owner-only
//! socket of the entry that serves the conversation. Idempotent by the
//! request's instruction, so an unanswered one is simply sent again.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::Value;

#[cfg(unix)]
async fn ask(door: &Path, line: &Value, patience: std::time::Duration) -> Result<Value> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    const ANSWER_LIMIT: u64 = 64 * 1024;
    let exchange = async {
        let mut stream = crate::control_client::connect_owner(door)
            .await
            .context("The conversation's door is not open")?;
        stream.write_all(format!("{line}\n").as_bytes()).await?;
        let mut answer = Vec::new();
        stream
            .take(ANSWER_LIMIT)
            .read_to_end(&mut answer)
            .await
            .context("The door gave no answer")?;
        serde_json::from_slice(&answer).context("The door gave no complete answer")
    };
    tokio::time::timeout(patience, exchange)
        .await
        .context("The door did not answer in time")?
}

#[cfg(not(unix))]
async fn ask(_door: &Path, _line: &Value, _patience: std::time::Duration) -> Result<Value> {
    bail!("The local door requires Unix")
}

pub(crate) async fn submit(door: &Path, request: &Value) -> Result<String> {
    let answer = ask(door, request, std::time::Duration::from_secs(10)).await?;
    if let Some(original) = answer["accepted"].as_str() {
        return Ok(original.to_string());
    }
    bail!(
        "The door did not take it: {}",
        answer["refused"].as_str().unwrap_or("no reason given")
    )
}

/// Whether the engine behind the door would take work of its conversation now.
/// An entry of an earlier release does not know the question: an error too.
pub(crate) async fn takes_work(door: &Path, conversation: &str) -> Result<bool> {
    let question = serde_json::json!({"takes_work": conversation});
    let answer = ask(door, &question, std::time::Duration::from_secs(3)).await?;
    answer["takes_work"]
        .as_bool()
        .context("The door did not say whether it takes work")
}
