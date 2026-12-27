//! The publications of an integrating entry that the new core serves: its
//! entry keeps the journal and signs. The Matrix bodies go on calling this
//! socket, which their signed installation names.

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::App;
use crate::interaction::InteractionConfig;

const PATIENCE: std::time::Duration = std::time::Duration::from_secs(20);
const LONGEST: u64 = 1 << 20;

/// What a command names: one publication, or the group its part is of.
fn named(selected: &str) -> Option<String> {
    let (operation, rest) = selected.split_once(' ')?;
    let group = |v: &Value| v["binding_sha256"].as_str().map(str::to_owned);
    match operation {
        "inspect" | "confirm" => rest.split_whitespace().next().map(str::to_owned),
        "commit" => group(&serde_json::from_str(rest).ok()?),
        "complete" => group(&serde_json::from_str::<Value>(rest).ok()?["request"]),
        _ => None,
    }
}

/// The answer of the entry that publishes now, or None: this store answers.
pub(super) async fn moved(
    app: &App,
    cfg: &InteractionConfig,
    selected: &str,
) -> Result<Option<Value>> {
    let Some(socket) = &cfg.matrix_publication_socket else {
        return Ok(None);
    };
    if !app.shared.engine_flag.foreign(cfg.entry())? {
        return Ok(None);
    }
    let store = &app.shared.store;
    if let Some(id) = named(selected)
        && store.matrix_publication_held(cfg.human_id, cfg.entry(), &id)?
    {
        // Begun here, finished here.
        return Ok(None);
    }
    if selected == "retire" {
        store.matrix_publication_retire(cfg.human_id, cfg.entry())?;
    }
    tokio::time::timeout(PATIENCE, ask(socket, selected))
        .await
        .context("The entry that publishes did not answer in time")?
        .context("The entry that publishes")
        .map(Some)
}

async fn ask(socket: &std::path::Path, selected: &str) -> Result<Value> {
    let mut stream = crate::control_client::connect_owner(socket).await?;
    let envelope = json!({"command": format!("matrix publication {selected}"),
        "nonce": uuid::Uuid::new_v4().to_string()});
    stream.write_all(format!("{envelope}\n").as_bytes()).await?;
    let mut line = String::new();
    BufReader::new(stream.take(LONGEST))
        .read_line(&mut line)
        .await?;
    let mut answer: Value = serde_json::from_str(&line).context("gave no answer")?;
    anyhow::ensure!(
        answer["ok"] == true,
        "refused: {}",
        answer["error"].as_str().unwrap_or("no reason given")
    );
    Ok(answer["result"].take())
}
