//! The single-writer fence of the old engine's heartbeat (#1823, design
//! §9.4 step 1, P6a).
//!
//! Every heartbeat pass (the scheduled tick with its mailbox observation and
//! admission, lane recovery, delivery recovery and terminal recovery) and
//! every owner action that mutates producer state (rebind-inbox) runs only
//! while this engine owns the entry, and each of its writes is checked
//! against the ownership epoch **at commit**: the engine flag's owner
//! revision, which every committed flip increments, read when the pass began
//! and read again under a direct admission that is held through the write.
//! A slow read that began under one ownership is therefore rejected when it
//! finishes under another, even across old → new → old (the revision moved
//! twice). The direct admission holds a handover's rest while the write
//! runs, so no flip lands in between.
//!
//! The migration hold is a separate owner record: it stops every pass
//! without touching the owner's global and lane pauses, which are restored
//! exactly when it is released.
//!
//! With no engine flag for the entry (not opted in, never moved) the fence
//! is inert and says so in status (`fence.engaged = false`): the runbook
//! activates the binding before a migration.

use super::*;
use crate::engine_flag::{EngineFlag, Route};

/// Why a pass or a write was fenced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Fenced {
    /// The migration hold is set.
    MigrationHold,
    /// Another engine owns the entry (or a handover of it is in progress).
    OwnedElsewhere,
    /// The ownership changed since the pass began.
    EpochChanged { began: u64, now: u64 },
}

impl std::fmt::Display for Fenced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MigrationHold => f.write_str("Heartbeat migration hold is set"),
            Self::OwnedElsewhere => {
                f.write_str("Another engine owns this entry; the heartbeat is fenced")
            }
            Self::EpochChanged { began, now } => write!(
                f,
                "Ownership epoch moved from {began} to {now} during the heartbeat pass; its result is discarded"
            ),
        }
    }
}

impl std::error::Error for Fenced {}

/// The ownership a pass began under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Epoch(Option<u64>);

/// The ownership a pass may begin under: `Err` when held or owned
/// elsewhere (the pass does nothing, consumes no check, moves no cursor).
pub(crate) fn begin(
    flag: &EngineFlag,
    store: &crate::store::Store,
    human: i64,
    entry: SessionKey,
) -> Result<Epoch> {
    if store.heartbeat_migration_hold(human, entry)?.is_some() {
        return Err(Fenced::MigrationHold.into());
    }
    match flag.ownership(entry)? {
        None => Ok(Epoch(None)),
        Some((true, epoch)) => Ok(Epoch(Some(epoch))),
        Some((false, _)) => Err(Fenced::OwnedElsewhere.into()),
    }
}

/// Runs one write of a pass that began at `epoch`, under a direct admission
/// held through it, only if the ownership is still that epoch.
pub(crate) fn commit<T>(
    flag: &EngineFlag,
    entry: SessionKey,
    epoch: Epoch,
    write: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let route = flag.try_direct(entry)?;
    if route == Route::Journaled {
        return Err(Fenced::OwnedElsewhere.into());
    }
    let _admitted = flag.confirm_on_drop(route);
    let now = match flag.ownership(entry)? {
        None => None,
        Some((true, now)) => Some(now),
        Some((false, _)) => return Err(Fenced::OwnedElsewhere.into()),
    };
    match (epoch.0, now) {
        (began, now) if began == now => write(),
        (began, now) => Err(Fenced::EpochChanged {
            began: began.unwrap_or(0),
            now: now.unwrap_or(0),
        }
        .into()),
    }
}

/// Whether an error is a fence (an expected refusal, not a fault).
pub(crate) fn is_fenced(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Fenced>().is_some()
}

/// The fence as status shows it: which engine produces for the entry.
pub(crate) fn status(
    flag: &EngineFlag,
    store: &crate::store::Store,
    human: i64,
    entry: SessionKey,
) -> Result<Value> {
    let hold = store.heartbeat_migration_hold(human, entry)?;
    let ownership = flag.ownership(entry)?;
    let engine = match ownership {
        Some((false, _)) => "new",
        _ => "old",
    };
    Ok(serde_json::json!({
        "producer_engine": engine,
        "fence": {
            "engaged": ownership.is_some(),
            "epoch": ownership.map(|(_, epoch)| epoch),
            "producing": engine == "old" && hold.is_none(),
        },
        "migration_hold": hold,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_flag::EngineFlagConfig;
    use daimon_engine_flag::{Engine, FlagStore, WriterEvidence};

    const K: SessionKey = SessionKey {
        chat_id: -1001,
        thread_id: 1,
    };

    fn flag(path: &std::path::Path) -> EngineFlag {
        EngineFlag::open(Some(&EngineFlagConfig {
            store: path.to_path_buf(),
            topics: vec![crate::engine_flag::key(K).as_str().to_string()],
            cross_engine: false,
            doors: Default::default(),
        }))
        .unwrap()
    }

    fn store() -> (tempfile::NamedTempFile, crate::store::Store) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store =
            crate::store::Store::open(file.path(), &[100], &crate::app::tests::sample_defaults())
                .unwrap();
        (file, store)
    }

    /// Moves the entry to `to` through a whole handover (the flip
    /// increments the owner revision).
    fn flip(path: &std::path::Path, to: Engine) {
        let mut driver = FlagStore::open(path).unwrap();
        let now = crate::engine_flag::now();
        let key = crate::engine_flag::key(K);
        let h = driver.begin(&key, to, now, 60_000).unwrap();
        driver.at_rest(&h.id, now).unwrap();
        driver
            .writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), now)
            .unwrap();
        driver.exported(&h.id, "sha256:bundle", now).unwrap();
        driver.positioned(&h.id, now).unwrap();
        driver.imported(&h.id, now).unwrap();
        driver.verified(&h.id, true, now).unwrap();
        driver.flip(&h.id, now).unwrap();
        driver.release(&h.id, now).unwrap();
    }

    #[test]
    fn a_write_runs_only_under_the_epoch_its_pass_began_with() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let f = flag(&path);
        let (_file, s) = store();
        let epoch = begin(&f, &s, 100, K).unwrap();
        assert_eq!(commit(&f, K, epoch, || Ok(7)).unwrap(), 7);
        // A slow read began under the old epoch; the entry moves to the new
        // engine and back before it finishes: its write is rejected.
        flip(&path, Engine::New);
        let moved = commit(&f, K, epoch, || Ok(()));
        assert!(moved.as_ref().is_err_and(is_fenced), "{moved:?}");
        assert!(begin(&f, &s, 100, K).is_err_and(|e| is_fenced(&e)));
        flip(&path, Engine::Old);
        let back = commit(&f, K, epoch, || Ok(()));
        assert!(
            matches!(
                back.as_ref().unwrap_err().downcast_ref::<Fenced>(),
                Some(Fenced::EpochChanged { .. })
            ),
            "{back:?}"
        );
        // A new pass begins under the current epoch.
        let current = begin(&f, &s, 100, K).unwrap();
        assert!(commit(&f, K, current, || Ok(())).is_ok());
    }

    #[test]
    fn a_handover_in_progress_fences_the_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let f = flag(&path);
        let (_file, s) = store();
        let epoch = begin(&f, &s, 100, K).unwrap();
        let mut driver = FlagStore::open(&path).unwrap();
        driver
            .begin(
                &crate::engine_flag::key(K),
                Engine::New,
                crate::engine_flag::now(),
                60_000,
            )
            .unwrap();
        let fenced = commit(&f, K, epoch, || Ok(()));
        assert!(fenced.is_err_and(|e| is_fenced(&e)));
    }

    #[test]
    fn status_reports_the_producing_engine_and_the_hold() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let f = flag(&path);
        let (_file, s) = store();
        let v = status(&f, &s, 100, K).unwrap();
        assert_eq!(v["producer_engine"], "old");
        assert_eq!(v["fence"]["engaged"], true);
        assert_eq!(v["fence"]["producing"], true);
        flip(&path, Engine::New);
        let v = status(&f, &s, 100, K).unwrap();
        assert_eq!(v["producer_engine"], "new");
        assert_eq!(v["fence"]["producing"], false);
        // Without a flag the fence is inert, and says so.
        let inert = status(&EngineFlag::disabled(), &s, 100, K).unwrap();
        assert_eq!(inert["fence"]["engaged"], false);
        assert_eq!(inert["producer_engine"], "old");
        assert!(begin(&EngineFlag::disabled(), &s, 100, K).is_ok());
    }

    #[test]
    fn the_migration_hold_leaves_the_owners_pauses_as_they_were() {
        let (_file, s) = store();
        s.ensure_session(K, 100, &crate::app::tests::sample_defaults())
            .unwrap();
        s.set_session_codex_thread(K, "integrator").unwrap();
        // The owner's choice: global resumed, Messaging paused.
        s.heartbeat_control(100, K, HeartbeatCommand::Resume { generation: 0 })
            .unwrap();
        let before = s
            .heartbeat_control(100, K, HeartbeatCommand::Status)
            .unwrap();
        s.set_heartbeat_migration_hold(100, K, Some("migrating to the core"), 1)
            .unwrap();
        let held = begin(&EngineFlag::disabled(), &s, 100, K);
        assert!(held.is_err_and(|e| is_fenced(&e)));
        let during = s
            .heartbeat_control(100, K, HeartbeatCommand::Status)
            .unwrap();
        assert_eq!(during["paused"], before["paused"]);
        assert_eq!(during["generation"], before["generation"]);
        assert_eq!(during["lanes"], before["lanes"]);
        s.set_heartbeat_migration_hold(100, K, None, 2).unwrap();
        assert!(begin(&EngineFlag::disabled(), &s, 100, K).is_ok());
        let after = s
            .heartbeat_control(100, K, HeartbeatCommand::Status)
            .unwrap();
        assert_eq!(after["lanes"], before["lanes"]);
        assert_eq!(after["generation"], before["generation"]);
        assert!(
            s.set_heartbeat_migration_hold(100, K, Some(" "), 3)
                .is_err()
        );
    }
}
