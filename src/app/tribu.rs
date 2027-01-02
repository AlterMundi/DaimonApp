//! Human-per-message admission into the existing private topic writer.
use super::*;
use crate::config::TribuMode;
use serde_json::{Value, json};

/// Read the exact source through the authenticated maintained ingress API.
/// The socket caller supplies only an ID, never authority or prompt text.
pub(super) async fn source(shared: &AppShared, id: &str) -> Result<Option<Value>> {
    let p = shared
        .config
        .tribu
        .as_ref()
        .context("Tribu is not configured")?;
    let raw = private_file(&p.owner_client_file)?;
    let cfg: Value = serde_json::from_slice(&raw)?;
    if cfg["schema"] != "dm.tribu-human-client/v1" || cfg["being_ref"] != p.being_ref {
        bail!("Tribu owner-client identity mismatch");
    }
    let token = private_file(Path::new(
        cfg["token_file"]
            .as_str()
            .context("missing scoped token path")?,
    ))?;
    let ca = private_file(Path::new(
        cfg["service_ca"]
            .as_str()
            .context("missing ingress CA path")?,
    ))?;
    let base = cfg["service_url"].as_str().context("missing ingress URL")?;
    let url = reqwest::Url::parse(base)?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("invalid Tribu ingress URL");
    }
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .add_root_certificate(reqwest::Certificate::from_pem(&ca)?)
        .build()?;
    let response = client
        .post(format!("{}/attention", base.trim_end_matches('/')))
        .bearer_auth(std::str::from_utf8(&token)?.trim())
        .json(&json!({"id":id}))
        .send()
        .await
        .context("Tribu source unavailable")?;
    if response.content_length().is_some_and(|n| n > 128 * 1024) {
        bail!("Tribu source too large");
    }
    let raw = response
        .bytes()
        .await
        .context("Tribu source body unavailable")?;
    if raw.len() > 128 * 1024 {
        bail!("Tribu source too large");
    }
    let value: Value = serde_json::from_slice(&raw)?;
    if value["ok"] != true || value["being_ref"] != p.being_ref {
        bail!("Tribu source authentication rejected");
    }
    let record = value["result"]["request"].clone();
    if value["result"]["actionable"] != true
        || record["id"] != id
        || record["human"]["telegram_id"] != p.human_id
        || record["being_ref"] != p.being_ref
        || record["attestation"]["kind"] != "authenticated-telegram-ingress"
        || record["source"]["date"]
            .as_i64()
            .is_none_or(|d| d < p.activated_after)
        || !record["routing"].as_array().is_some_and(|routes| {
            routes.iter().any(|r| {
                r["label"] == p.body_label
                    && r["embodiment_id"] == p.embodiment_id
                    && r["literal"].as_str().is_some_and(|s| s.starts_with('@'))
            })
        })
    {
        return Ok(None);
    }
    Ok(Some(record))
}

fn private_file(path: &Path) -> Result<Vec<u8>> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = options
        .open(path)
        .context("cannot open private Tribu configuration")?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > 128 * 1024 {
        bail!("invalid private Tribu file");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            bail!("Tribu configuration file is not owner-private");
        }
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Controls the already-admitted native turn only; never submits new inference.
pub(super) async fn settle(shared: &AppShared, id: &str) -> Result<()> {
    let Some(item) = shared.store.tribu_execution(id)? else {
        return Ok(());
    };
    if let (Some(status), Some(turn)) = (item["terminal"].as_str(), item["native_turn"].as_str()) {
        if matches!(status, "completed" | "failed" | "interrupted") {
            shared.store.tribu_reconcile(id, turn, status)?;
            return Ok(());
        }
    }
    // No turn of this Gateway runs, so none can be asked or interrupted. What a
    // lost one left uncertain stays so, and is told by /tribu status.
    Ok(())
}

/// Human entry can settle a lost terminal notification from native evidence.
/// This reads only already-admitted execution metadata and submits no model.
async fn reconcile_pending(shared: &AppShared, key: SessionKey) -> Result<()> {
    for item in shared.store.tribu_unsettled(key)? {
        let id = item["id"].as_str().context("missing retained admission")?;
        settle(shared, id).await?;
    }
    Ok(())
}

#[cfg(unix)]
pub(super) async fn start(app: App) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::UnixListener,
    };
    let Some(p) = app.shared.config.tribu.as_ref() else {
        return Ok(());
    };
    let user = app
        .shared
        .store
        .get_user(p.human_id)?
        .filter(|u| u.allowed)
        .context("Tribu paired human is not authorized on this listener")?;
    let session = app
        .shared
        .store
        .get_session(p.key())?
        .context("Select an existing native conversation before enabling Tribu admission")?;
    // The selected chat/topic and owner establish the binding. Its title is
    // presentation and may be I/O or a human-selected name.
    if user.tg_user_id != p.human_id {
        bail!("Tribu topic binding mismatch");
    }
    app.shared.store.tribu_check_owner(p.key(), p.human_id)?;
    if p.mode == TribuMode::Bounded {
        app.shared.store.tribu_check_thread(&session)?;
        // Re-establish cancellation of previously admitted work after a process
        // restart. This is a native control action, never a model wake or replay.
        let paused = app.shared.store.tribu_status(p.key())?["paused"] == true;
        for item in app.shared.store.tribu_unsettled(p.key())? {
            let Some(deadline) = item["deadline_at"]
                .as_str()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            else {
                continue;
            };
            let delay = if paused {
                Duration::ZERO
            } else {
                (deadline.with_timezone(&Utc) - Utc::now())
                    .to_std()
                    .unwrap_or_default()
            };
            let shared = app.shared.clone();
            let id = item["id"]
                .as_str()
                .context("retained admission ID missing")?
                .to_string();
            tokio::spawn(async move {
                sleep(delay).await;
                if settle(&shared, &id).await.is_err() {
                    tracing::warn!("Tribu retained deadline interruption unconfirmed");
                }
            });
        }
    }
    let parent = p
        .socket_path
        .parent()
        .context("Tribu socket has no parent")?;
    let meta = fs::symlink_metadata(parent)?;
    if !meta.is_dir()
        || meta.file_type().is_symlink()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o077 != 0
    {
        bail!("Tribu socket directory must be owner-private");
    }
    if let Ok(meta) = fs::symlink_metadata(&p.socket_path) {
        use std::os::unix::fs::FileTypeExt;
        if !meta.file_type().is_socket() || meta.uid() != unsafe { libc::geteuid() } {
            bail!("Tribu socket path occupied");
        }
        // Store instance lock was acquired first; no other qualified listener
        // can own this stale socket for this same destination database.
        fs::remove_file(&p.socket_path)?;
    }
    let listener = UnixListener::bind(&p.socket_path)?;
    fs::set_permissions(&p.socket_path, fs::Permissions::from_mode(0o600))?;
    let path = p.socket_path.clone();
    tokio::spawn(async move {
        loop {
            let accepted =
                tokio::select! {_ = app.shared.shutdown.cancelled()=>break, v=listener.accept()=>v};
            let Ok((stream, _)) = accepted else { break };
            if !stream
                .peer_cred()
                .is_ok_and(|cred| cred.uid() == unsafe { libc::geteuid() })
            {
                continue;
            }
            // Serialize admission handshakes. The topic writer remains separate
            // and shares its queue with ordinary human private messages.
            let result = tokio::time::timeout(Duration::from_secs(20), async {
                let mut stream = BufReader::new(stream);
                let mut bytes = Vec::new();
                use tokio::io::AsyncReadExt;
                (&mut stream)
                    .take(1025)
                    .read_until(b'\n', &mut bytes)
                    .await?;
                if bytes.len() > 1024 || bytes.last() != Some(&b'\n') {
                    bail!("invalid Tribu admission frame");
                }
                let request: Value = serde_json::from_slice(&bytes)?;
                let response = match handle_socket(&app, &request).await {
                    Ok(result) => json!({"ok":true,"result":result}),
                    Err(_) => json!({"ok":false,"error":"admission_rejected"}),
                };
                let mut raw = serde_json::to_vec(&response)?;
                raw.push(b'\n');
                stream.get_mut().write_all(&raw).await?;
                Ok::<_, anyhow::Error>(())
            })
            .await;
            if !matches!(result, Ok(Ok(()))) {
                tracing::warn!(
                    "Tribu local admission transport uncertain; durable journal retained"
                );
            }
        }
        let _ = fs::remove_file(path);
    });
    Ok(())
}

#[cfg(not(unix))]
pub(super) async fn start(app: App) -> Result<()> {
    if app.shared.config.tribu.is_some() {
        bail!("Tribu local admission requires a Unix listener");
    }
    Ok(())
}

pub(super) async fn handle_socket(app: &App, request: &Value) -> Result<Value> {
    let p = app.shared.config.tribu.as_ref().context("Tribu disabled")?;
    if request["op"] == "status" && request.as_object().is_some_and(|v| v.len() == 1) {
        return if p.mode == TribuMode::Interaction {
            app.shared.store.tribu_integrated_status(p.key())
        } else {
            app.shared.store.tribu_status(p.key())
        };
    }
    if request["op"] == "reconcile" && request.as_object().is_some_and(|v| v.len() == 1) {
        if p.mode == TribuMode::Bounded {
            reconcile_pending(&app.shared, p.key()).await?;
        }
        return if p.mode == TribuMode::Interaction {
            app.shared.store.tribu_integrated_status(p.key())
        } else {
            app.shared.store.tribu_status(p.key())
        };
    }
    let retry = request["op"] == "retry";
    if (!retry && request["op"] != "admit") || request.as_object().is_none_or(|v| v.len() != 2) {
        bail!("unsupported admission operation");
    }
    let source_id = request["source_id"]
        .as_str()
        .filter(|id| id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit()))
        .context("invalid source ID")?;
    let id = format!("tribu:{source_id}");
    if !retry {
        if let Some(old) = app.shared.store.tribu_admission(&id)? {
            return Ok(json!({"id":old.id,"state":old.state,"duplicate":true}));
        }
    }
    // #1785: the new core owns the Tribu conversation: the request is
    // journaled for it (once, by its source id), never this Gateway's turn.
    if super::new_core::owned_by_new(app, p.key()) {
        if retry {
            bail!("The new core owns this conversation; it never retries uncertain work");
        }
        let record = source(&app.shared, source_id)
            .await?
            .context("Tribu source no longer actionable")?;
        return super::new_core::journal_tribe(app, p.key(), source_id, &record);
    }
    bail!("Nobody serves this conversation: the source was not taken");
}
