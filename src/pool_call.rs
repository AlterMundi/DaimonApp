//! Client for the host's Claude pool-call service (`adapters/claude/pool-call.py`).
//! One JSON line each way. The service selects a pool slot by headroom (no pinned
//! seat) and never another provider. Errors carry fixed messages only: provider
//! output and source text never enter error chains or logs.
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

pub const SUMMARY_SCHEMA: &str = "daimon.pool-call.summary/v1";
pub const MODELS: [&str; 2] = ["claude-sonnet-5-5", "claude-haiku-5-5"];
const MAX_ENTRIES: usize = 240;
/// The service's line limit, newline included.
const MAX_REQUEST: usize = 512 * 1024;
/// The service's title bound, in characters.
const MAX_TITLE_CHARS: usize = 400;
const MAX_RESPONSE: u64 = 256 * 1024;
/// Same byte bound as the observer card commit.
const MAX_SUMMARY_BYTES: usize = 16_000;
const MAX_SUPPORTS: usize = 6;
/// The service waits at most 30 s for its call lock, then at most two 150 s
/// attempts (the second only after a definite refusal before any work).
pub const TIMEOUT: Duration = Duration::from_secs(360);

pub const TIMED_OUT: &str = "pool summary timed out; outcome uncertain";
pub const FAILED: &str = "pool summary failed; outcome uncertain";
pub const MALFORMED: &str = "pool summary response malformed; outcome uncertain";

/// Refused before provider work: the attempt may be released without `--retry`.
#[derive(Debug)]
pub struct Rejected {
    pub code: &'static str,
}

impl Rejected {
    pub fn label(&self) -> &'static str {
        match self.code {
            "daily_cap" => "pool_daily_cap",
            "pool_unavailable" => "pool_unavailable",
            "rate_limited" => "pool_rate_limited",
            "busy" => "pool_busy",
            "invalid_request" => "pool_invalid_request",
            "oversize" => "pool_request_oversize",
            "unreachable" => "pool_unreachable",
            _ => "pool_rejected",
        }
    }
}

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "pool summary rejected before provider work ({})",
            self.code
        )
    }
}

impl std::error::Error for Rejected {}

pub fn rejected(error: &anyhow::Error) -> Option<&Rejected> {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<Rejected>())
}

/// Summarize bounded entries; returns the summary and at most six supporting
/// positions, always including the last entry (as the native summarizer does).
pub async fn summarize(
    socket: &Path,
    model: &str,
    instructions: &str,
    title: &str,
    context: &[String],
) -> Result<(String, Vec<usize>)> {
    context.len().checked_sub(1).context("empty source")?;
    let title: String = title.chars().take(MAX_TITLE_CHARS).collect();
    let request = json!({"schema": SUMMARY_SCHEMA, "model": model, "instructions": instructions,
        "title": title, "entries": context});
    let mut line = serde_json::to_vec(&request)?;
    if context.len() > MAX_ENTRIES || line.len() + 1 > MAX_REQUEST {
        return Err(Rejected { code: "oversize" }.into());
    }
    line.push(b'\n');
    let Ok(stream) = tokio::net::UnixStream::connect(socket).await else {
        return Err(Rejected {
            code: "unreachable",
        }
        .into());
    };
    let exchange = tokio::time::timeout(TIMEOUT, async move {
        let mut stream = stream;
        stream.write_all(&line).await?;
        let mut reader = BufReader::new(stream).take(MAX_RESPONSE);
        let mut text = String::new();
        reader.read_line(&mut text).await?;
        Ok::<_, std::io::Error>(text)
    })
    .await;
    match exchange {
        Ok(Ok(text)) => parse(&text, context.len()),
        Ok(Err(_)) => bail!(FAILED),
        Err(_) => bail!(TIMED_OUT),
    }
}

fn parse(text: &str, count: usize) -> Result<(String, Vec<usize>)> {
    let value: Value = serde_json::from_str(text.trim_end()).map_err(|_| anyhow!(MALFORMED))?;
    match value["state"].as_str() {
        Some("complete") => {}
        Some("rejected") => {
            let code = match value["code"].as_str() {
                Some("daily_cap") => "daily_cap",
                Some("pool_unavailable") => "pool_unavailable",
                Some("rate_limited") => "rate_limited",
                Some("busy") => "busy",
                Some("invalid_request") => "invalid_request",
                // An unknown code does not prove that no work started.
                _ => bail!(FAILED),
            };
            return Err(Rejected { code }.into());
        }
        _ => bail!(FAILED),
    }
    let summary = value["summary"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= MAX_SUMMARY_BYTES)
        .ok_or_else(|| anyhow!(MALFORMED))?
        .to_owned();
    let mut indices = value["recent_indices"]
        .as_array()
        .ok_or_else(|| anyhow!(MALFORMED))?
        .iter()
        .map(|v| {
            v.as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n < count)
                .ok_or_else(|| anyhow!(MALFORMED))
        })
        .collect::<Result<Vec<_>>>()?;
    if indices.len() > MAX_SUPPORTS {
        bail!(MALFORMED);
    }
    indices.push(count - 1);
    indices.sort_unstable();
    indices.dedup();
    if indices.len() > MAX_SUPPORTS {
        indices.remove(0);
    }
    Ok((summary, indices))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    async fn serve_once(
        reply: &'static str,
    ) -> (
        tempfile::TempDir,
        std::path::PathBuf,
        tokio::task::JoinHandle<Value>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pool.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            write.write_all(reply.as_bytes()).await.unwrap();
            serde_json::from_str(&line).unwrap()
        });
        (dir, path, task)
    }

    fn entries(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("entry {i}")).collect()
    }

    #[tokio::test]
    async fn complete_summary_keeps_bounded_supports_and_sends_the_wire_shape() {
        let (_dir, path, task) = serve_once(
            "{\"state\":\"complete\",\"summary\":\"Purpose: x\",\"recent_indices\":[0,1],\"model\":\"claude-sonnet-5-5\",\"slot\":\"slot-a\"}\n",
        )
        .await;
        let (summary, supports) = summarize(
            &path,
            "claude-sonnet-5-5",
            "policy",
            "Observer #t",
            &entries(4),
        )
        .await
        .unwrap();
        assert_eq!(summary, "Purpose: x");
        assert_eq!(supports, vec![0, 1, 3]);
        let sent = task.await.unwrap();
        assert_eq!(sent["schema"], SUMMARY_SCHEMA);
        assert_eq!(sent["model"], "claude-sonnet-5-5");
        assert_eq!(sent["instructions"], "policy");
        assert_eq!(sent["entries"].as_array().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn rejections_are_definite_and_failures_are_uncertain() {
        let (_dir, path, _task) =
            serve_once("{\"state\":\"rejected\",\"code\":\"daily_cap\"}\n").await;
        let error = summarize(&path, "claude-sonnet-5-5", "p", "t", &entries(2))
            .await
            .unwrap_err();
        assert_eq!(rejected(&error).unwrap().label(), "pool_daily_cap");

        let (_dir, path, _task) = serve_once(
            "{\"state\":\"failed\",\"code\":\"timeout\",\"remote_completion\":\"unknown\"}\n",
        )
        .await;
        let error = summarize(&path, "claude-sonnet-5-5", "p", "t", &entries(2))
            .await
            .unwrap_err();
        assert!(rejected(&error).is_none());
        assert_eq!(error.to_string(), FAILED);
    }

    #[tokio::test]
    async fn unknown_rejection_codes_stay_uncertain() {
        let (_dir, path, _task) =
            serve_once("{\"state\":\"rejected\",\"code\":\"future\"}\n").await;
        let error = summarize(&path, "claude-sonnet-5-5", "p", "t", &entries(2))
            .await
            .unwrap_err();
        assert!(rejected(&error).is_none());
        assert_eq!(error.to_string(), FAILED);
    }

    #[tokio::test]
    async fn malformed_or_out_of_bounds_output_is_uncertain() {
        for reply in [
            "not json\n",
            "{\"state\":\"complete\",\"summary\":\"x\",\"recent_indices\":[9]}\n",
            "{\"state\":\"complete\",\"summary\":\" \",\"recent_indices\":[]}\n",
            "{\"state\":\"complete\",\"summary\":\"x\",\"recent_indices\":[0,1,0,1,0,1,0]}\n",
        ] {
            let (_dir, path, _task) = serve_once(reply).await;
            let error = summarize(&path, "claude-sonnet-5-5", "p", "t", &entries(2))
                .await
                .unwrap_err();
            assert!(rejected(&error).is_none());
            assert_eq!(error.to_string(), MALFORMED);
        }
    }

    #[test]
    fn summary_byte_bound_matches_the_card_commit() {
        let long = "ñ".repeat(9_000); // 9 000 chars, 18 000 bytes
        let reply = json!({"state": "complete", "summary": long, "recent_indices": []}).to_string();
        assert_eq!(parse(&reply, 2).unwrap_err().to_string(), MALFORMED);
    }

    #[tokio::test]
    async fn long_titles_are_truncated_to_the_service_bound() {
        let (_dir, path, task) =
            serve_once("{\"state\":\"complete\",\"summary\":\"x\",\"recent_indices\":[]}\n").await;
        let title = "ñ".repeat(500);
        summarize(&path, "claude-sonnet-5-5", "p", &title, &entries(1))
            .await
            .unwrap();
        assert_eq!(
            task.await.unwrap()["title"]
                .as_str()
                .unwrap()
                .chars()
                .count(),
            400
        );
    }

    #[tokio::test]
    async fn oversize_or_unreachable_requests_never_reach_the_service() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("none.sock");
        let error = summarize(&missing, "claude-sonnet-5-5", "p", "t", &entries(241))
            .await
            .unwrap_err();
        assert_eq!(rejected(&error).unwrap().code, "oversize");
        let error = summarize(&missing, "claude-sonnet-5-5", "p", "t", &entries(2))
            .await
            .unwrap_err();
        assert_eq!(rejected(&error).unwrap().code, "unreachable");
    }
}
