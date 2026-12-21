//! The old engine's side of the heartbeat obligation transfer (#1823 P6b,
//! design §9.4): owner commands under `heartbeat transfer`, each run under
//! the fence's write lock while the migration hold is set.
//!
//! - `publish-hold`: publishes this producer's hold in the engine flag store
//!   at the migration hold's generation, over the producer's source binding.
//!   The new core takes it (P3) only while this engine has nothing in flight.
//! - `export PATH`: writes the inventory (`daimon.attention-inventory/v2`,
//!   the inbox obligations in its inbox source's member) to `PATH`, only
//!   while this engine owns the entry, is held and drained (no admission of
//!   it on the entry), under a direct admission at its owner revision,
//!   recorded with that revision. It names no attachments: nothing of this
//!   engine is pinned evidence.
//! - `import PATH` / `verify PATH`: the new core's inventory back, after the
//!   conversation came back to this engine, under a direct admission at its
//!   current owner revision; `verify` checks the same document.
//! - `settle ID`: the owner settles an old return with no known outcome, or
//!   a carried batch, after looking at it.
//! - `migration-release` (in `heartbeat.rs`) asks [`release`] first: the
//!   producer resumes only when nothing was exported, the ownership never
//!   moved since the export, or a reverse inventory was verified; otherwise
//!   both producers stay held. It releases the flag hold too.

use super::fence::{Fenced, writes};
use crate::engine_flag::{EngineFlag, Route};
use crate::models::SessionKey;
use crate::store::{Store, TransferRefusal};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::path::Path;

fn refused(why: impl Into<String>) -> anyhow::Error {
    TransferRefusal(why.into()).into()
}

/// The migration hold must be set, and the flag engaged for the entry.
fn held(flag: &EngineFlag, store: &Store, human: i64, entry: SessionKey) -> Result<u64> {
    if store.heartbeat_migration_hold(human, entry)?.is_none() {
        return Err(refused("set heartbeat migration-hold first"));
    }
    if !flag.engaged(entry)? {
        return Err(refused(
            "the engine flag is not engaged for this entry: activate its binding first",
        ));
    }
    store.heartbeat_migration_hold_generation(human, entry)
}

/// A direct admission of this engine on the entry, and its owner revision.
fn ours(
    flag: &EngineFlag,
    entry: SessionKey,
) -> Result<(crate::engine_flag::ConfirmGuard<'_>, u64)> {
    let route = flag.try_direct(entry)?;
    if route == Route::Journaled {
        return Err(Fenced::OwnedElsewhere.into());
    }
    let guard = flag.confirm_on_drop(route);
    match flag.ownership(entry)? {
        Some((true, revision)) => Ok((guard, revision)),
        _ => Err(Fenced::OwnedElsewhere.into()),
    }
}

/// Publishes this producer's hold at the migration hold's generation.
pub(crate) fn publish(
    flag: &EngineFlag,
    store: &Store,
    human: i64,
    entry: SessionKey,
    now_ms: i64,
) -> Result<Value> {
    let _writes = writes();
    let generation = held(flag, store, human, entry)?;
    let binding = store.heartbeat_transfer_binding(human, entry)?;
    let hold = flag.publish_hold(
        entry,
        generation,
        &binding,
        u64::try_from(now_ms).unwrap_or(0),
    )?;
    store.heartbeat_transfer_published(human, entry, generation, &binding, now_ms)?;
    Ok(json!({"published": hold}))
}

fn read(path: &Path) -> Result<Vec<u8>> {
    anyhow::ensure!(path.is_absolute(), "Name the inventory by an absolute path");
    let meta = std::fs::symlink_metadata(path)
        .with_context(|| format!("Inventory {} unavailable", path.display()))?;
    anyhow::ensure!(
        meta.is_file()
            && usize::try_from(meta.len()).unwrap_or(usize::MAX)
                <= crate::store::MAX_INVENTORY_BYTES,
        "The inventory is not a regular file within its bound"
    );
    Ok(std::fs::read(path)?)
}

/// Writes `bytes` to a new file at `path` (never over an existing one).
fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("Could not create {}", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Exports the producer's obligations to `path`.
pub(crate) fn export(
    flag: &EngineFlag,
    store: &Store,
    human: i64,
    entry: SessionKey,
    path: &Path,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Value> {
    anyhow::ensure!(path.is_absolute(), "Name the inventory by an absolute path");
    let _writes = writes();
    let generation = held(flag, store, human, entry)?;
    match flag.producer_hold(entry)? {
        Some(h) if h.generation == generation && h.held() => {}
        _ => {
            return Err(refused(format!(
                "no producer hold is published at generation {generation}: heartbeat transfer publish-hold"
            )));
        }
    }
    // Held and drained: nothing of this engine is in flight on the entry.
    let in_flight = flag.admissions_held(entry)?;
    if in_flight > 0 {
        return Err(refused(format!(
            "{in_flight} admission(s) of this engine are still in flight on the entry: wait until status shows fence.stopped"
        )));
    }
    let (_admitted, revision) = ours(flag, entry)?;
    let out = store.heartbeat_transfer_export(human, entry, generation, now)?;
    let bytes = serde_json::to_vec_pretty(&out.inventory)?;
    let digest = crate::store::transfer_digest(&bytes);
    write_new(path, &bytes)?;
    store.heartbeat_transfer_exported(
        human,
        entry,
        generation,
        &digest,
        Some(revision),
        &out,
        now.timestamp_millis(),
    )?;
    Ok(json!({
        "exported": path,
        "digest": digest,
        "inbox": out.inventory.sources.values().find_map(|s| s.inbox.as_ref()).map(|i| json!({
            "cursor": i.cursor, "own": i.own, "excluded": i.excluded,
            "messages": i.messages.len(),
        })),
        "generation": generation,
        "binding": out.inventory.binding,
        "owner_revision": revision,
        "unreconciled": out.inventory.unreconciled.iter().map(|u| &u.batch).collect::<Vec<_>>(),
        "notes": out.notes,
    }))
}

/// Imports the new core's inventory back, once the entry is this engine's
/// again, at its current owner revision.
pub(crate) fn import(
    flag: &EngineFlag,
    store: &Store,
    human: i64,
    entry: SessionKey,
    path: &Path,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Value> {
    let bytes = read(path)?;
    let _writes = writes();
    held(flag, store, human, entry)?;
    let (_admitted, revision) = ours(flag, entry)?;
    store.heartbeat_transfer_import(human, entry, &bytes, Some(revision), now)
}

/// Verifies the reverse inventory imported from `path`.
pub(crate) fn verify(
    store: &Store,
    human: i64,
    entry: SessionKey,
    path: &Path,
    now_ms: i64,
) -> Result<Value> {
    let bytes = read(path)?;
    let _writes = writes();
    store.heartbeat_transfer_verify(human, entry, &bytes, now_ms)
}

/// The owner settles `id` (an old return with no known outcome, or a batch
/// the new core handed back), while held and this engine's.
pub(crate) fn settle(
    flag: &EngineFlag,
    store: &Store,
    human: i64,
    entry: SessionKey,
    id: &str,
) -> Result<Value> {
    let _writes = writes();
    held(flag, store, human, entry)?;
    let (_admitted, _) = ours(flag, entry)?;
    store.heartbeat_transfer_settle(human, entry, id)
}

/// Checked by `migration-release` before the producer resumes: refuses
/// while both producers must stay held, and releases the flag hold.
pub(crate) fn release(
    flag: &EngineFlag,
    store: &Store,
    human: i64,
    entry: SessionKey,
    now_ms: i64,
) -> Result<()> {
    if !flag.engaged(entry)? {
        return Ok(());
    }
    let owner = flag.ownership(entry)?.map(|(_, revision)| revision);
    let generation = match store.heartbeat_transfer_may_release(human, entry, owner)? {
        Ok(generation) => generation,
        Err(why) => return Err(refused(why)),
    };
    if let Some(generation) = generation
        && flag
            .producer_hold(entry)?
            .is_some_and(|h| h.generation == generation && h.held())
    {
        flag.release_hold(entry, generation, u64::try_from(now_ms).unwrap_or(0))
            .map_err(|e| {
                refused(format!(
                    "the producer hold is taken by the new core, which still owns the conversation: {e:#}"
                ))
            })?;
    }
    Ok(())
}

/// `heartbeat transfer ...` from the owner console.
pub(crate) fn command(
    flag: &EngineFlag,
    store: &Store,
    human: i64,
    entry: SessionKey,
    args: &str,
) -> Result<Value> {
    let now = chrono::Utc::now();
    let fields: Vec<&str> = args.split_whitespace().collect();
    match fields.as_slice() {
        ["status"] => Ok(json!({
            "transfer": store.heartbeat_transfer_status(human, entry)?,
            "producer_hold": flag.producer_hold(entry)?,
            "binding": store.heartbeat_transfer_binding(human, entry).ok(),
        })),
        ["publish-hold"] => publish(flag, store, human, entry, now.timestamp_millis()),
        ["export", path] => export(flag, store, human, entry, Path::new(path), now),
        ["import", path] => import(flag, store, human, entry, Path::new(path), now),
        ["verify", path] => verify(store, human, entry, Path::new(path), now.timestamp_millis()),
        ["settle", id] => settle(flag, store, human, entry, id),
        _ => anyhow::bail!(
            "Expected heartbeat transfer status|publish-hold|export PATH|import PATH|verify PATH|settle ID"
        ),
    }
}

#[cfg(test)]
#[path = "transfer_tests.rs"]
mod tests;
