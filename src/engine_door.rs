//! The sender's side of the new engine's local door (#1694,
//! docs/core-rewrite-entry.md): one request, one answer, over the owner-only
//! socket of the entry that serves the conversation. Idempotent by the
//! request's instruction, so an unanswered one is simply sent again.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::Value;

#[cfg(unix)]
pub(crate) async fn submit(door: &Path, request: &Value) -> Result<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    const ANSWER_LIMIT: u64 = 64 * 1024;
    let exchange = async {
        let mut stream = crate::control_client::connect_owner(door)
            .await
            .context("The conversation's door is not open")?;
        stream.write_all(format!("{request}\n").as_bytes()).await?;
        let mut answer = Vec::new();
        stream
            .take(ANSWER_LIMIT)
            .read_to_end(&mut answer)
            .await
            .context("The door gave no answer")?;
        let answer: Value =
            serde_json::from_slice(&answer).context("The door gave no complete answer")?;
        if let Some(original) = answer["accepted"].as_str() {
            return Ok(original.to_string());
        }
        bail!(
            "The door did not take it: {}",
            answer["refused"].as_str().unwrap_or("no reason given")
        )
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), exchange)
        .await
        .context("The door did not answer in time")?
}

#[cfg(not(unix))]
pub(crate) async fn submit(_door: &Path, _request: &Value) -> Result<String> {
    bail!("The local door requires Unix")
}
