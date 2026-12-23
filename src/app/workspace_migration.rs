//! Owner operations that move one idle topic into its permanent workspace.
//!
//! See docs/topic-workspace-migration.md. Preparation is idempotent under a
//! migration ID and changes no execution state; commit switches the topic
//! directory at one SQLite boundary while keeping the same native session.
//! Settle then brings a Claude console's profile, transcript and resident
//! console to the committed directory, only while the topic is idle.

use super::creation::{
    topic_workspace_fixed_worker, topic_workspace_pinned, workspace_for_migration,
    workspace_for_topic, workspace_migration_plan,
};
use super::*;
use crate::store::WorkspaceMigration;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn migration_id(raw: &str) -> Result<String> {
    let id = uuid::Uuid::parse_str(raw).context("Migration ID must be a UUID")?;
    anyhow::ensure!(
        id.to_string() == raw,
        "Migration ID must be a canonical UUID"
    );
    Ok(raw.to_owned())
}

fn git(directory: &Path, args: &[&str]) -> Result<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .context("Git is unavailable")?;
    anyhow::ensure!(
        output.status.success(),
        "Git {} failed",
        args.first().copied().unwrap_or_default()
    );
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

fn full_commit(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The canonical repository root outside every topic workspace and its HEAD.
pub(super) fn canonical_repository(path: &str, root: &Path) -> Result<(PathBuf, String)> {
    let repo = App::validate_independent_topic_workspace(Path::new(path))?;
    anyhow::ensure!(
        !repo.starts_with(root),
        "Select a canonical repository outside topic workspaces"
    );
    let coordinates = git(&repo, &["rev-parse", "--show-toplevel", "HEAD"])
        .context("Canonical repository has no readable HEAD")?;
    let (top, commit) = coordinates
        .split_once('\n')
        .context("Canonical repository identity is incomplete")?;
    anyhow::ensure!(
        Path::new(top).canonicalize()? == repo && full_commit(commit),
        "Select the canonical repository root with an exact HEAD"
    );
    Ok((repo, commit.to_owned()))
}

fn checkout_name(origin: &Path) -> String {
    let name: String = origin
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .take(96)
        .collect();
    let name = name.trim_start_matches('.');
    if name.is_empty() {
        "repository".to_owned()
    } else {
        name.to_owned()
    }
}

/// An existing checkout is reusable only when it is the exact clean pinned
/// clone of the selected repository. Anything else is preserved and refused.
fn verify_checkout(checkout: &Path, origin: &Path, commit: &str) -> Result<()> {
    let top = git(checkout, &["rev-parse", "--show-toplevel"])
        .context("The topic checkout is not a Git checkout; preserved")?;
    let origin_url = git(checkout, &["config", "--get", "remote.origin.url"]).unwrap_or_default();
    let head = git(checkout, &["rev-parse", "HEAD"])?;
    let dirty = git(checkout, &["status", "--porcelain"])?;
    anyhow::ensure!(
        Path::new(&top).canonicalize()? == checkout.canonicalize()?
            && Path::new(&origin_url) == origin
            && head == commit
            && dirty.is_empty(),
        "The topic checkout differs from the selected repository and commit; preserved"
    );
    Ok(())
}

fn stage_checkout(folder: &Path, id: &str, origin: &Path, commit: &str) -> Result<PathBuf> {
    let checkout = folder.join(checkout_name(origin));
    match std::fs::symlink_metadata(&checkout) {
        Ok(metadata) => {
            anyhow::ensure!(
                metadata.is_dir(),
                "The topic checkout path is in use; preserved"
            );
            verify_checkout(&checkout, origin, commit)?;
            return Ok(checkout);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("Could not inspect the topic checkout"),
    }
    // A staging directory named by this migration ID was never published, so
    // a retry may replace it.
    let staging = folder.join(format!(".migration-{id}"));
    if std::fs::symlink_metadata(&staging).is_ok() {
        std::fs::remove_dir_all(&staging).context("Could not reset unpublished staging")?;
    }
    let origin_text = origin.to_str().context("Repository path is not UTF-8")?;
    let staging_text = staging.to_str().context("Staging path is not UTF-8")?;
    git(
        folder,
        &[
            "clone",
            "--quiet",
            "--no-checkout",
            "--",
            origin_text,
            staging_text,
        ],
    )?;
    git(&staging, &["checkout", "--quiet", "--detach", commit])?;
    std::fs::rename(&staging, &checkout).context("Could not publish the topic checkout")?;
    verify_checkout(&checkout, origin, commit)?;
    Ok(checkout)
}

/// Write CONTINUITY.md once; an existing authored file is preserved.
fn ensure_continuity(folder: &Path, title: &str, migration: &WorkspaceMigration) -> Result<bool> {
    use std::io::Write;
    let date = chrono::Utc::now().format("%Y-%m-%d");
    let repository = match &migration.repository {
        Some(repo) => format!(
            "- Repository: {} at commit {} (checkout {}).",
            repo["locator"].as_str().unwrap_or_default(),
            repo["commit"].as_str().unwrap_or_default(),
            Path::new(repo["checkout"].as_str().unwrap_or_default())
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default(),
        ),
        None => "- No repository selected; the topic works in this folder.".to_owned(),
    };
    let native = migration.native_session.as_deref().map_or_else(
        || "No native session yet.".to_owned(),
        |id| format!("Native session {id} continues unchanged."),
    );
    // The root chat is a conversation, not a forum topic.
    let (source, noun) = if migration.key.thread_id == 0 {
        ("the root chat".to_owned(), "conversation")
    } else {
        (format!("topic {}", migration.key.thread_id), "topic")
    };
    let body = format!(
        "# {title}\n\n## Purpose\nRecord the purpose of this {noun} here.\n\n## Original request\nSource: {source}, Gateway session {session}. The retained conversation history holds the original request.\n\n## Current state\n- Workspace prepared by migration {id} on {date}.\n{repository}\n- {native}\n\n## Decisions\n- {date}: this {noun} moved into its own workspace (source: owner migration {id}).\n\n## Next steps\n- Review this file and record the current state and next steps.\n",
        session = migration.session_id,
        id = migration.id,
    );
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    match options.open(folder.join("CONTINUITY.md")) {
        Ok(mut file) => {
            file.write_all(body.as_bytes())?;
            file.sync_all()?;
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error).context("Could not prepare CONTINUITY.md"),
    }
}

fn relocatable_harness(
    app: &App,
    key: SessionKey,
    human: i64,
    plan: &Value,
    projectless: bool,
) -> Result<String> {
    let cfg = super::routing::profile(&app.shared)?;
    let harness = plan["harness"]
        .as_str()
        .context("Topic harness is unknown")?;
    if key.thread_id == 0 {
        // The paired chat's root conversation has no forum topic and no
        // portable route. Only its Codex thread moves, projectless, into its
        // own folder; a Claude transcript or profile there stays refused.
        let session = plan["workspace"]["session_id"]
            .as_i64()
            .context("Root chat session is unknown")?;
        let store = &app.shared.store;
        // Fails closed if a future route ever reaches thread 0.
        anyhow::ensure!(
            projectless
                && harness == "codex"
                && cfg.portable_route(key).is_none()
                && !topic_workspace_fixed_worker(&cfg, key)
                && store.empty_topic_profile(key, human)?.is_none()
                && store.topic_native_session(session, "claude")?.is_none(),
            "The root chat moves only as a projectless Codex conversation"
        );
        return Ok(harness.to_owned());
    }
    // The Claude-served general keeps its console's directory: no settle or
    // turn-time relocation reaches its native session yet, so a committed
    // move would refuse every later turn as a workspace mismatch.
    anyhow::ensure!(
        cfg.general_claude(key).is_none(),
        "The Claude-served general conversation has no qualified workspace relocation"
    );
    // A Claude topic created empty is pinned to its worker's configured
    // directory, and the Claude route already accepts exactly its permanent
    // folder instead. A projectless migration targets that folder, so it is
    // the per-topic transition for such a topic. Fixed workers stay refused.
    let pinned_claude_to_own_folder = projectless
        && harness == "claude"
        && !topic_workspace_fixed_worker(&cfg, key)
        && app
            .shared
            .store
            .empty_topic_profile(key, human)?
            .is_some_and(|profile| profile.harness == crate::execution::Harness::Claude);
    anyhow::ensure!(
        pinned_claude_to_own_folder
            || !topic_workspace_pinned(&app.shared.store, &cfg, key, human)?,
        "The selected worker requires a per-topic profile transition"
    );
    anyhow::ensure!(
        matches!(harness, "claude" | "codex"),
        "This harness has no qualified workspace relocation"
    );
    Ok(harness.to_owned())
}

pub(super) fn prepare(
    app: &App,
    key: SessionKey,
    human: i64,
    session: i64,
    id: &str,
    repository: Option<&str>,
) -> Result<Value> {
    let id = migration_id(id)?;
    let store = &app.shared.store;
    let recorded = store.workspace_migration(&id, key, human)?;
    if let Some((existing, value)) = &recorded {
        anyhow::ensure!(
            existing.session_id == session,
            "Migration belongs to another session"
        );
        if value["state"] != "prepared" {
            return Ok(value.clone());
        }
    }
    let plan = workspace_migration_plan(app, key, human, session, None)?;
    anyhow::ensure!(
        plan["active"] == false && plan["writer_held"] == false,
        "Topic is active or held"
    );
    let harness = relocatable_harness(app, key, human, &plan, repository.is_none())?;
    let root = PathBuf::from(
        plan["workspace_root"]
            .as_str()
            .context("No topic workspace root")?,
    );
    let current = store
        .get_session(key)?
        .filter(|row| row.id == session)
        .context("Topic session changed")?;
    let selected = repository
        .map(|path| canonical_repository(path, &root))
        .transpose()?
        .map(|(origin, head)| -> Result<(PathBuf, String)> {
            // A retry keeps the commit pinned by the first preparation.
            let pinned = recorded
                .as_ref()
                .and_then(|(existing, _)| existing.repository.as_ref())
                .filter(|repo| repo["origin"] == json!(origin))
                .and_then(|repo| repo["commit"].as_str().map(str::to_owned));
            let commit = pinned.unwrap_or(head);
            git(
                &origin,
                &["cat-file", "-e", &format!("{commit}^{{commit}}")],
            )
            .context("The pinned commit is no longer in the canonical repository")?;
            Ok((origin, commit))
        })
        .transpose()?;
    // Refuse a changed selection or a concurrent migration before any staging.
    if let Some((existing, _)) = &recorded {
        anyhow::ensure!(
            existing
                .repository
                .as_ref()
                .map(|repo| repo["origin"].clone())
                == selected.as_ref().map(|(origin, _)| json!(origin)),
            "Migration ID was prepared for a different selection"
        );
    }
    anyhow::ensure!(
        !store.workspace_migration_unfinished(key, &id)?,
        "Another migration of this topic is unfinished"
    );
    let adopted = workspace_for_migration(app, key, human, Some(session))?;
    anyhow::ensure!(adopted["folder_ready"] == true, "Topic folder is not ready");
    let folder = PathBuf::from(
        adopted["conversation_folder"]
            .as_str()
            .context("Topic folder is unavailable")?,
    );
    let (target, repository) = match selected {
        Some((origin, commit)) => {
            let checkout = stage_checkout(&folder, &id, &origin, &commit)?;
            let doc = json!({"origin":origin,"commit":commit,"checkout":checkout,
                "locator":format!("git:{}", origin.display())});
            (checkout, Some(doc))
        }
        None => (folder.clone(), None),
    };
    let migration = WorkspaceMigration {
        id,
        key,
        human,
        session_id: session,
        harness: harness.clone(),
        native_session: store.topic_native_session(session, &harness)?,
        previous_cwd: current.cwd.clone(),
        target_cwd: target,
        folder: folder.clone(),
        repository,
    };
    let title = if key.thread_id == 0 {
        super::ROOT_CHAT_TITLE
    } else {
        current.session_title.as_deref().unwrap_or("Topic")
    };
    let continuity_created = ensure_continuity(&folder, title, &migration)?;
    let mut value = store.prepare_workspace_migration(&migration)?;
    value["continuity_created"] = json!(continuity_created);
    Ok(value)
}

pub(super) fn commit(
    app: &App,
    key: SessionKey,
    human: i64,
    session: i64,
    id: &str,
) -> Result<Value> {
    let id = migration_id(id)?;
    let store = &app.shared.store;
    let (migration, value) = store
        .workspace_migration(&id, key, human)?
        .context("Unknown migration")?;
    if value["state"] == "prepared" {
        // Re-read the prepared files immediately before the switch.
        let plan = workspace_migration_plan(app, key, human, session, None)?;
        anyhow::ensure!(
            plan["active"] == false && plan["writer_held"] == false,
            "Topic is active or held"
        );
        anyhow::ensure!(
            relocatable_harness(app, key, human, &plan, migration.repository.is_none())?
                == migration.harness,
            "Topic harness changed after preparation"
        );
        let adopted = workspace_for_migration(app, key, human, None)?;
        anyhow::ensure!(
            adopted["folder_ready"] == true
                && adopted["conversation_folder"] == json!(migration.folder),
            "Topic folder changed after preparation"
        );
        anyhow::ensure!(
            App::validate_independent_topic_workspace(&migration.target_cwd)?
                == migration.target_cwd,
            "Prepared directory changed"
        );
        if let Some(repo) = &migration.repository {
            verify_checkout(
                &migration.target_cwd,
                Path::new(
                    repo["origin"]
                        .as_str()
                        .context("Missing repository origin")?,
                ),
                repo["commit"]
                    .as_str()
                    .context("Missing repository commit")?,
            )?;
        }
    }
    store.commit_workspace_migration(&id, key, human, session)
}

pub(super) fn abort(
    app: &App,
    key: SessionKey,
    human: i64,
    session: i64,
    id: &str,
) -> Result<Value> {
    let id = migration_id(id)?;
    app.shared
        .store
        .abort_workspace_migration(&id, key, human, session)
}

/// Record a committed Claude migration for a topic whose Gateway directory is
/// already its own folder while its native transcript and console still use
/// FROM, so settle and the turn-time relocation can finish the move.
pub(super) fn repair(
    app: &App,
    key: SessionKey,
    human: i64,
    session: i64,
    id: &str,
    native: &str,
    from: &str,
) -> Result<Value> {
    let id = migration_id(id)?;
    let native = uuid::Uuid::parse_str(native)
        .ok()
        .map(|value| value.to_string())
        .filter(|value| value == native)
        .context("Expected the exact native session ID")?;
    let from = PathBuf::from(from);
    anyhow::ensure!(
        from.is_absolute() && from.to_str().is_some() && from.is_dir(),
        "The previous directory must be an existing absolute path"
    );
    let plan = workspace_migration_plan(app, key, human, session, None)?;
    anyhow::ensure!(
        plan["active"] == false && plan["writer_held"] == false,
        "Topic is active or held"
    );
    anyhow::ensure!(
        plan["harness"] == "claude",
        "Only a Claude topic is repaired"
    );
    anyhow::ensure!(
        super::routing::profile(&app.shared)?
            .general_claude(key)
            .is_none(),
        "The Claude-served general conversation has no qualified workspace relocation"
    );
    let current = app
        .shared
        .store
        .get_session(key)?
        .filter(|row| row.id == session)
        .context("Topic session changed")?;
    let binding = workspace_for_topic(app, key, human, None)?;
    anyhow::ensure!(binding["folder_ready"] == true, "Topic folder is not ready");
    let folder = PathBuf::from(
        binding["conversation_folder"]
            .as_str()
            .context("Topic folder is unavailable")?,
    );
    anyhow::ensure!(
        current.cwd.starts_with(&folder),
        "The topic does not run in its own folder"
    );
    app.shared
        .store
        .record_workspace_repair(&WorkspaceMigration {
            id,
            key,
            human,
            session_id: session,
            harness: "claude".to_owned(),
            native_session: Some(native),
            previous_cwd: from,
            target_cwd: current.cwd,
            folder,
            repository: None,
        })
}

/// Bring the topic's Claude console to its committed directory: profile,
/// native transcript in every configuration directory, and a resident console
/// started in the previous one. The console worker does it under the writer
/// lease every turn takes and refuses unless the console is idle.
pub(super) async fn settle(app: &App, human: i64, args: &str) -> Result<Value> {
    use tokio::io::AsyncWriteExt;
    let cfg = super::routing::profile(&app.shared)?;
    anyhow::ensure!(cfg.human_id == human, "Topic workspace owner mismatch");
    let [topic, session, id] = args.split(' ').collect::<Vec<_>>()[..] else {
        bail!("Expected topics workspace settle TOPIC SESSION_ID MIGRATION_ID");
    };
    let topic = topic.parse::<i64>()?;
    anyhow::ensure!(topic > 0, "A specific topic is required");
    let session = session.parse::<i64>()?;
    let id = migration_id(id)?;
    let key = SessionKey::new(cfg.chat_id, Some(topic));
    let store = &app.shared.store;
    let (migration, value) = store
        .workspace_migration(&id, key, human)?
        .context("Unknown migration")?;
    anyhow::ensure!(
        migration.session_id == session,
        "Migration belongs to another session"
    );
    anyhow::ensure!(value["state"] == "committed", "Migration is not committed");
    anyhow::ensure!(
        migration.harness == "claude",
        "Only a Claude topic is settled"
    );
    let plan = workspace_migration_plan(app, key, human, session, None)?;
    anyhow::ensure!(
        plan["active"] == false && plan["writer_held"] == false,
        "Topic is active or held"
    );
    anyhow::ensure!(plan["harness"] == "claude", "Topic harness changed");
    let current = store
        .get_session(key)?
        .filter(|row| row.id == session)
        .context("Topic session changed")?;
    anyhow::ensure!(
        current.cwd == migration.target_cwd,
        "Topic directory changed after the migration"
    );
    let (engine, worker) =
        super::routing::portable_topic(&app.shared, key).context("Topic has no Claude worker")?;
    anyhow::ensure!(
        engine == crate::interaction::ForegroundEngine::Claude,
        "Topic has no Claude worker"
    );
    anyhow::ensure!(
        !worker
            .worker_command
            .iter()
            .any(|part| part.ends_with("code-mode-worker.py")),
        "A Code Mode worker topic relocates at its next turn"
    );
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
    let mut request = json!({
        "topicId": session.to_string(),
        "workspace": migration.target_cwd,
        "from": migration.previous_cwd,
    });
    if let Some(native) = migration.native_session.as_deref() {
        request["sessionId"] = json!(native);
    }
    store.record_workspace_settle(&id, key, human, session, None)?;
    // Nothing reached the console unless the worker ran: withdraw the fence.
    let spawned = tokio::process::Command::new(&worker.worker_command[0])
        .args(&worker.worker_command[1..position])
        .args(["--console-workspace-settle", profile])
        .env_clear()
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            store.withdraw_workspace_settle(&id)?;
            return Err(error).context("Could not start the console worker");
        }
    };
    let mut stdin = child.stdin.take().context("Console settle pipe missing")?;
    let mut line = serde_json::to_vec(&request)?;
    line.push(b'\n');
    stdin.write_all(&line).await?;
    drop(stdin);
    // Stopping a console, waiting for it and starting it again is bounded.
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(180),
        child.wait_with_output(),
    )
    .await
    .context("Console workspace settle timed out; rerun it with the same ID")??;
    if !output.status.success() {
        // An unknown failure may have changed files: the fence stays.
        let detail = String::from_utf8_lossy(&output.stderr);
        let last = detail
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("");
        bail!(
            "The console worker failed during the workspace settle; rerun it with the same ID ({})",
            last.chars().take(300).collect::<String>()
        );
    }
    let console: Value = serde_json::from_slice(&output.stdout)?;
    match settle_readback(&console) {
        SettleReadback::Record => {
            store.record_workspace_settle(&id, key, human, session, Some(&console))?
        }
        SettleReadback::Withdraw => store.withdraw_workspace_settle(&id)?,
        SettleReadback::Keep => {}
    }
    let (_, mut value) = store
        .workspace_migration(&id, key, human)?
        .context("Migration record unavailable")?;
    value["console"] = console;
    Ok(value)
}

#[derive(Debug, PartialEq)]
enum SettleReadback {
    /// Settled in the new directory: recorded.
    Record,
    /// Refused with no history of the session in the new directory (the
    /// worker reads the files, not its own attempt): abort stays available.
    Withdraw,
    /// Anything else, including a refusal while some history is already in
    /// the new directory (`effects` true or absent): the fence stays, abort
    /// is refused, and rerunning the settle with the same ID completes it.
    Keep,
}

fn settle_readback(console: &Value) -> SettleReadback {
    if console["settled"] == true && console["transcriptInWorkspace"] != false {
        SettleReadback::Record
    } else if console["settled"] == false && console["effects"] == false {
        SettleReadback::Withdraw
    } else {
        SettleReadback::Keep
    }
}

#[cfg(test)]
mod settle_readback_tests {
    use super::*;

    #[test]
    fn only_a_refusal_with_nothing_in_the_new_directory_withdraws_the_fence() {
        let refused = |effects: Value| {
            settle_readback(
                &json!({"settled": false, "reason": "console_stop_unconfirmed", "effects": effects}),
            )
        };
        assert_eq!(refused(json!(false)), SettleReadback::Withdraw);
        assert_eq!(refused(json!(true)), SettleReadback::Keep);
        assert_eq!(refused(Value::Null), SettleReadback::Keep);
        assert_eq!(
            settle_readback(&json!({"settled": true, "effects": true})),
            SettleReadback::Record
        );
        assert_eq!(
            settle_readback(&json!({"settled": true, "transcriptInWorkspace": false})),
            SettleReadback::Keep
        );
    }
}
