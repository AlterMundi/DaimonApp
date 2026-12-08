//! Owner operations that move one idle topic into its permanent workspace.
//!
//! See docs/topic-workspace-migration.md. Preparation is idempotent under a
//! migration ID and changes no execution state; commit switches the topic
//! directory at one SQLite boundary while keeping the same native session.

use super::creation::{
    topic_workspace_fixed_worker, topic_workspace_pinned, workspace_for_migration,
    workspace_migration_plan,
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
