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
//!
//! **The #1797 bridge.** While the new core owns the conversation and no
//! handover of it is in progress, this engine is still the heartbeat's only
//! producer: a pass begins in bridge mode and its batch is journaled for
//! the new core (`new_core::journal_heartbeat`) instead of a native turn.
//! The same epoch and hold checks apply to each write, under a bridge
//! reservation in the flag store (granted only while the new core owns the
//! entry at the pass's revision and no handover is in progress), which
//! holds rest as a direct admission does, through the journal placement
//! and the local outcome.
//! The producer moves to the new core only through the migration hold
//! (design §9.4): the hold stops the bridge before the core's attention
//! module produces for that conversation.

use super::*;
use crate::engine_flag::{ConfirmGuard, EngineFlag, Route};

/// Why a pass or a write was fenced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Fenced {
    /// The migration hold is set.
    MigrationHold,
    /// The migration hold was set (and perhaps released) since the pass
    /// began: its work is discarded.
    HoldChanged,
    /// Another engine is taking or has taken the entry and this engine is
    /// not its producer (a handover of it is in progress).
    OwnedElsewhere,
    /// The ownership changed since the pass began.
    EpochChanged { began: u64, now: u64 },
}

impl std::fmt::Display for Fenced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MigrationHold => f.write_str("Heartbeat migration hold is set"),
            Self::HoldChanged => f.write_str(
                "The heartbeat migration hold changed during the pass; its result is discarded",
            ),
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

impl Fenced {
    /// Whether the entry is (or is becoming) another engine's: its state
    /// here is no longer this engine's to correct.
    pub(crate) fn ownership_moved(&self) -> bool {
        matches!(self, Self::OwnedElsewhere | Self::EpochChanged { .. })
    }
}

/// What a pass began under: the entry's ownership epoch (the engine flag's
/// owner revision; `None` with no flag for it) and the migration hold's
/// generation, which every set and release increments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Epoch {
    owner: Option<u64>,
    /// The new core owned the conversation when the pass began: the #1797
    /// bridge (the batch is journaled for it).
    bridge: bool,
    hold: u64,
    human: i64,
    entry: SessionKey,
}

/// Serializes every fenced check-and-write with every migration hold
/// change in this process (#1823 review): a hold set while a pass runs is
/// seen by the pass's next write, never raced by it, with or without an
/// engine flag.
static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl Epoch {
    /// Whether the pass began as the #1797 bridge (the new core owns the
    /// conversation; this engine journals its batches for it).
    pub(crate) fn bridge(&self) -> bool {
        self.bridge
    }
}

fn writes() -> std::sync::MutexGuard<'static, ()> {
    WRITES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The ownership a pass may begin under: `Err` when held or while a
/// handover of the entry is in progress (the pass does nothing, consumes no
/// check, moves no cursor).
pub(crate) fn begin(
    flag: &EngineFlag,
    store: &crate::store::Store,
    human: i64,
    entry: SessionKey,
) -> Result<Epoch> {
    let _writes = writes();
    if store.heartbeat_migration_hold(human, entry)?.is_some() {
        return Err(Fenced::MigrationHold.into());
    }
    let hold = store.heartbeat_migration_hold_generation(human, entry)?;
    let (owner, bridge) = match flag.ownership(entry)? {
        None => (None, false),
        Some((ours, epoch)) => {
            if flag.handover_in_progress(entry)? {
                return Err(Fenced::OwnedElsewhere.into());
            }
            (Some(epoch), !ours)
        }
    };
    Ok(Epoch {
        owner,
        bridge,
        hold,
        human,
        entry,
    })
}

/// Under [`WRITES`]: a direct admission (none in bridge mode: no handover
/// in progress instead), the same ownership epoch and the same hold
/// generation (no hold set) as when the pass began.
fn check<'a>(
    flag: &'a EngineFlag,
    store: &crate::store::Store,
    epoch: Epoch,
) -> Result<ConfirmGuard<'a>> {
    let admitted = if epoch.bridge {
        // A real reservation in the flag store (review r3): granted only
        // while the new core owns the entry at the pass's revision and no
        // handover is in progress, and it holds rest while it lives.
        let route = flag.bridge_reserve(epoch.entry, epoch.owner.unwrap_or(0))?;
        if route == Route::Journaled {
            return Err(if flag.handover_in_progress(epoch.entry)? {
                Fenced::OwnedElsewhere
            } else {
                Fenced::EpochChanged {
                    began: epoch.owner.unwrap_or(0),
                    now: flag.ownership(epoch.entry)?.map_or(0, |(_, e)| e),
                }
            }
            .into());
        }
        flag.confirm_on_drop(route)
    } else {
        let route = flag.try_direct(epoch.entry)?;
        if route == Route::Journaled {
            return Err(Fenced::OwnedElsewhere.into());
        }
        flag.confirm_on_drop(route)
    };
    let now = match flag.ownership(epoch.entry)? {
        None => None,
        Some((ours, now)) if ours != epoch.bridge => Some(now),
        Some((_, now)) => {
            return Err(Fenced::EpochChanged {
                began: epoch.owner.unwrap_or(0),
                now,
            }
            .into());
        }
    };
    if epoch.owner != now {
        return Err(Fenced::EpochChanged {
            began: epoch.owner.unwrap_or(0),
            now: now.unwrap_or(0),
        }
        .into());
    }
    if store
        .heartbeat_migration_hold(epoch.human, epoch.entry)?
        .is_some()
    {
        return Err(Fenced::MigrationHold.into());
    }
    if store.heartbeat_migration_hold_generation(epoch.human, epoch.entry)? != epoch.hold {
        return Err(Fenced::HoldChanged.into());
    }
    Ok(admitted)
}

/// Runs one write of a pass that began at `epoch`, under a direct admission
/// held through it, only if the ownership and the hold are still as the
/// pass began.
pub(crate) fn commit<T>(
    flag: &EngineFlag,
    store: &crate::store::Store,
    epoch: Epoch,
    write: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let _writes = writes();
    let _admitted = check(flag, store, epoch)?;
    write()
}

/// The direct admission of work that continues past this call (a send and
/// its outcome, a queued delivery's submission, a collector claim), taken
/// only under the pass's epoch and hold generation. While the returned
/// guard lives no handover reaches rest, so the ownership cannot move; a
/// hold set meanwhile stops the next pass, and work already started drains
/// with its actual outcome.
pub(crate) fn admit<'a>(
    flag: &'a EngineFlag,
    store: &crate::store::Store,
    epoch: Epoch,
) -> Result<ConfirmGuard<'a>> {
    let _writes = writes();
    check(flag, store, epoch)
}

/// How the worker may treat a queued heartbeat return (#1823 review r2).
pub(crate) enum WorkerAdmission<'a> {
    /// Still under its pass: submit it, holding this admission through the
    /// turn and its final accounting.
    Admitted { _held: ConfirmGuard<'a> },
    /// Refused by the migration hold while the entry is still this engine's
    /// at the pass's owner revision: record it known-unsent under this
    /// admission, then release it.
    HeldUnsent { _held: ConfirmGuard<'a> },
    /// The ownership moved (or cannot be held): write nothing; the row is
    /// transferred as it is.
    Moved,
}

/// The worker's admission of a queued heartbeat return, taken before its
/// first possible inventory write (supersession included) and held by the
/// caller through the turn and its final accounting, so no handover reaches
/// rest between them.
pub(crate) fn admit_worker<'a>(
    flag: &'a EngineFlag,
    store: &crate::store::Store,
    epoch: Epoch,
) -> Result<WorkerAdmission<'a>> {
    let _writes = writes();
    let refused = match check(flag, store, epoch) {
        Ok(admitted) => return Ok(WorkerAdmission::Admitted { _held: admitted }),
        Err(error) => match error.downcast_ref::<Fenced>() {
            Some(fenced) if fenced.ownership_moved() => return Ok(WorkerAdmission::Moved),
            Some(_) => error,
            None => return Err(error),
        },
    };
    // Held, not moved: the correction is this owner's only under a direct
    // admission at the same owner revision.
    match owner_only(flag, epoch) {
        Ok(admitted) => Ok(WorkerAdmission::HeldUnsent { _held: admitted }),
        Err(error) if is_fenced(&error) => {
            tracing::info!("Heartbeat return fenced ({refused:#}); ownership moved: {error:#}");
            Ok(WorkerAdmission::Moved)
        }
        Err(error) => Err(error),
    }
}

/// The final accounting of a queued heartbeat return, written by the worker
/// while it still holds `admission` (`None`: the turn carried no pass).
/// `None` returned: write nothing (not this engine's to correct).
pub(crate) fn worker_return_phase(
    admission: Option<&Result<WorkerAdmission<'_>>>,
    result: &Result<()>,
) -> Option<&'static str> {
    match admission {
        None | Some(Ok(WorkerAdmission::Admitted { .. })) => {}
        // Refused by the hold before any write, still ours at the pass's
        // owner revision: known unsent, recorded under that admission.
        Some(Ok(WorkerAdmission::HeldUnsent { .. })) => return Some("retained_unsent"),
        // Never submitted, and not ours to correct: the row stays as it is
        // for the owning engine.
        Some(Ok(WorkerAdmission::Moved) | Err(_)) => return None,
    }
    // A completed turn's own outcome is already recorded; this "uncertain"
    // changes nothing recorded (the store keeps an acknowledged terminal).
    let Err(error) = result else {
        return Some("uncertain");
    };
    match error.downcast_ref::<Fenced>() {
        Some(fenced) if fenced.ownership_moved() => None,
        // Refused by a hold under the worker's admission.
        Some(_) => Some("retained_unsent"),
        None if error.is::<crate::codex::NativeInputNotSubmitted>()
            || error.is::<crate::store::WorkflowReturnSuperseded>() =>
        {
            Some("retained_unsent")
        }
        None => Some("uncertain"),
    }
}

/// A direct admission at the pass's owner revision, whatever the hold.
fn owner_only(flag: &EngineFlag, epoch: Epoch) -> Result<ConfirmGuard<'_>> {
    if epoch.bridge {
        // Nothing of a bridge pass is queued to a worker here.
        return Err(Fenced::OwnedElsewhere.into());
    }
    let route = flag.try_direct(epoch.entry)?;
    if route == Route::Journaled {
        return Err(Fenced::OwnedElsewhere.into());
    }
    let admitted = flag.confirm_on_drop(route);
    let now = match flag.ownership(epoch.entry)? {
        None => None,
        Some((true, now)) => Some(now),
        Some((false, now)) => {
            return Err(Fenced::EpochChanged {
                began: epoch.owner.unwrap_or(0),
                now,
            }
            .into());
        }
    };
    if now != epoch.owner {
        return Err(Fenced::EpochChanged {
            began: epoch.owner.unwrap_or(0),
            now: now.unwrap_or(0),
        }
        .into());
    }
    Ok(admitted)
}

/// Sets or releases the migration hold, serialized with fenced writes.
pub(crate) fn set_hold(
    store: &crate::store::Store,
    human: i64,
    entry: SessionKey,
    reason: Option<&str>,
    now_ms: i64,
) -> Result<()> {
    let _writes = writes();
    store.set_heartbeat_migration_hold(human, entry, reason, now_ms)
}

/// Whether an error is a fence (an expected refusal, not a fault).
pub(crate) fn is_fenced(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Fenced>().is_some()
}

/// The fence as status shows it: which engine produces for the entry (this
/// one, also as the #1797 bridge of a conversation the new core owns). A
/// handover in progress fences production too.
pub(crate) fn status(
    flag: &EngineFlag,
    store: &crate::store::Store,
    human: i64,
    entry: SessionKey,
) -> Result<Value> {
    let hold = store.heartbeat_migration_hold(human, entry)?;
    let ownership = flag.ownership(entry)?;
    let handover = flag.handover_in_progress(entry)?;
    let in_flight = flag.admissions_held(entry)?;
    let owner = match ownership {
        Some((false, _)) => "new",
        _ => "old",
    };
    Ok(serde_json::json!({
        "producer_engine": "old",
        "conversation_owner": owner,
        "fence": {
            "engaged": ownership.is_some(),
            "bridge": owner == "new",
            "epoch": ownership.map(|(_, epoch)| epoch),
            "handover_in_progress": handover,
            "hold_generation": store.heartbeat_migration_hold_generation(human, entry)?,
            "in_flight": in_flight,
            "producing": hold.is_none() && !handover,
            // Stopped only once held and drained (review r3): no admission
            // or bridge reservation of this engine is left on the entry.
            "stopped": hold.is_some() && in_flight == 0,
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
            old_engine_off: false,
            global_stop: None,
            goes_on: Default::default(),
            new_topic_door: None,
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
        driver.flip(&h.id, || now).unwrap();
        driver.release(&h.id, now).unwrap();
    }

    fn fence_hold(s: &crate::store::Store) {
        set_hold(s, 100, K, Some("cutover"), 1).unwrap();
    }

    /// A pass in bridge mode is refused when a handover of the entry begins
    /// (no export may race a journaled batch) and when the hold is set.
    #[test]
    fn a_bridge_pass_is_fenced_by_a_handover_and_by_the_hold() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let f = flag(&path);
        let (_file, s) = store();
        flip(&path, Engine::New);
        let bridge = begin(&f, &s, 100, K).unwrap();
        assert!(bridge.bridge());
        let mut driver = FlagStore::open(&path).unwrap();
        let h = driver
            .begin(
                &crate::engine_flag::key(K),
                Engine::Old,
                crate::engine_flag::now(),
                60_000,
            )
            .unwrap();
        assert!(matches!(
            commit(&f, &s, bridge, || Ok(()))
                .unwrap_err()
                .downcast_ref::<Fenced>(),
            Some(Fenced::OwnedElsewhere)
        ));
        assert!(begin(&f, &s, 100, K).is_err_and(|e| is_fenced(&e)));
        driver
            .abort(&h.id, "test", crate::engine_flag::now())
            .unwrap();
        let bridge = begin(&f, &s, 100, K).unwrap();
        assert!(commit(&f, &s, bridge, || Ok(())).is_ok());
        fence_hold(&s);
        assert!(matches!(
            commit(&f, &s, bridge, || Ok(()))
                .unwrap_err()
                .downcast_ref::<Fenced>(),
            Some(Fenced::MigrationHold)
        ));
    }

    #[test]
    fn a_write_runs_only_under_the_epoch_its_pass_began_with() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let f = flag(&path);
        let (_file, s) = store();
        let epoch = begin(&f, &s, 100, K).unwrap();
        assert_eq!(commit(&f, &s, epoch, || Ok(7)).unwrap(), 7);
        // A slow read began under the old epoch; the entry moves to the new
        // engine and back before it finishes: its write is rejected.
        flip(&path, Engine::New);
        let moved = commit(&f, &s, epoch, || Ok(()));
        assert!(moved.as_ref().is_err_and(is_fenced), "{moved:?}");
        // A pass that begins now is the #1797 bridge; the old engine's
        // native pass is still refused.
        let bridge = begin(&f, &s, 100, K).unwrap();
        assert!(bridge.bridge());
        assert!(commit(&f, &s, bridge, || Ok(())).is_ok());
        flip(&path, Engine::Old);
        // The bridge pass is fenced once the conversation came back.
        let returned = commit(&f, &s, bridge, || Ok(()));
        assert!(
            matches!(
                returned.as_ref().unwrap_err().downcast_ref::<Fenced>(),
                Some(Fenced::EpochChanged { .. })
            ),
            "{returned:?}"
        );
        let back = commit(&f, &s, epoch, || Ok(()));
        assert!(
            matches!(
                back.as_ref().unwrap_err().downcast_ref::<Fenced>(),
                Some(Fenced::EpochChanged { .. })
            ),
            "{back:?}"
        );
        // A new pass begins under the current epoch.
        let current = begin(&f, &s, 100, K).unwrap();
        assert!(commit(&f, &s, current, || Ok(())).is_ok());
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
        let fenced = commit(&f, &s, epoch, || Ok(()));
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
        assert_eq!(v["conversation_owner"], "old");
        assert_eq!(v["fence"]["bridge"], false);
        // The new core owns the conversation: this engine still produces, as
        // the #1797 bridge, until the migration hold moves the producer.
        flip(&path, Engine::New);
        let v = status(&f, &s, 100, K).unwrap();
        assert_eq!(v["producer_engine"], "old");
        assert_eq!(v["conversation_owner"], "new");
        assert_eq!(v["fence"]["bridge"], true);
        assert_eq!(v["fence"]["producing"], true);
        fence_hold(&s);
        let v = status(&f, &s, 100, K).unwrap();
        assert_eq!(v["fence"]["producing"], false);
        assert!(begin(&f, &s, 100, K).is_err_and(|e| is_fenced(&e)));
        set_hold(&s, 100, K, None, 2).unwrap();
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

    /// Every flag configuration of a hold test: none, and an engaged one.
    fn flags(dir: &std::path::Path) -> Vec<(&'static str, EngineFlag)> {
        vec![
            ("disabled", EngineFlag::disabled()),
            ("engaged", flag(&dir.join("flag.sqlite"))),
        ]
    }

    /// SabioAstra, P6a item 1: a pass began at epoch N, its inbox read is
    /// slow; the hold is set meanwhile; the read's finish is refused (the
    /// owner revision did not move). The other interleaving: hold set and
    /// released during the read: still refused, the hold's generation
    /// moved. With and without an engine flag.
    #[test]
    fn a_hold_set_during_a_pass_fences_its_later_writes_in_both_interleavings() {
        let dir = tempfile::tempdir().unwrap();
        for (name, f) in flags(dir.path()) {
            let (_file, s) = store();
            let pass = begin(&f, &s, 100, K).unwrap();
            set_hold(&s, 100, K, Some("migrating"), 1).unwrap();
            let held = commit(&f, &s, pass, || Ok(()));
            assert!(
                matches!(
                    held.as_ref().unwrap_err().downcast_ref::<Fenced>(),
                    Some(Fenced::MigrationHold)
                ),
                "{name}: {held:?}"
            );
            assert!(
                begin(&f, &s, 100, K).is_err_and(|e| is_fenced(&e)),
                "{name}"
            );
            set_hold(&s, 100, K, None, 2).unwrap();
            let released = commit(&f, &s, pass, || Ok(()));
            assert!(
                matches!(
                    released.as_ref().unwrap_err().downcast_ref::<Fenced>(),
                    Some(Fenced::HoldChanged)
                ),
                "{name}: work across a hold and its release is discarded: {released:?}"
            );
            // Set and released entirely within the read.
            let pass = begin(&f, &s, 100, K).unwrap();
            set_hold(&s, 100, K, Some("again"), 3).unwrap();
            set_hold(&s, 100, K, None, 4).unwrap();
            assert!(
                commit(&f, &s, pass, || Ok(())).is_err_and(|e| is_fenced(&e)),
                "{name}"
            );
            let fresh = begin(&f, &s, 100, K).unwrap();
            assert_eq!(commit(&f, &s, fresh, || Ok(5)).unwrap(), 5, "{name}");
        }
    }

    /// A hold change waits for a fenced write in progress: the write and the
    /// hold never interleave.
    #[test]
    fn a_hold_change_is_serialized_with_a_fenced_write() {
        let (_file, s) = store();
        let s = std::sync::Arc::new(s);
        let f = EngineFlag::disabled();
        let pass = begin(&f, &s, 100, K).unwrap();
        let (done, set) = std::sync::mpsc::channel();
        commit(&f, &s, pass, || {
            let s = s.clone();
            std::thread::spawn(move || {
                set_hold(&s, 100, K, Some("migrating"), 1).unwrap();
                done.send(()).unwrap();
            });
            assert!(
                set.recv_timeout(std::time::Duration::from_millis(200))
                    .is_err(),
                "the hold waited for the write"
            );
            Ok(())
        })
        .unwrap();
        set.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert!(s.heartbeat_migration_hold(100, K).unwrap().is_some());
    }

    /// SabioAstra, P6a items 2 and 4: a delivery selected by a pass, then an
    /// old -> new -> old round trip before its actual admission: refused,
    /// and the refusal says the entry moved (nothing is corrected here). A
    /// hold set after the enqueue: refused, still ours (retained unsent).
    #[test]
    fn a_queued_delivery_is_admitted_only_under_its_selecting_pass() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let f = flag(&path);
        let (_file, s) = store();
        let selected = begin(&f, &s, 100, K).unwrap();
        flip(&path, Engine::New);
        flip(&path, Engine::Old);
        let moved = admit(&f, &s, selected).map(|_| ()).unwrap_err();
        let fenced = moved.downcast_ref::<Fenced>().unwrap();
        assert!(matches!(fenced, Fenced::EpochChanged { .. }), "{fenced:?}");
        assert!(fenced.ownership_moved());

        let selected = begin(&f, &s, 100, K).unwrap();
        set_hold(&s, 100, K, Some("migrating"), 1).unwrap();
        let held = admit(&f, &s, selected).map(|_| ()).unwrap_err();
        let fenced = held.downcast_ref::<Fenced>().unwrap();
        assert_eq!(fenced, &Fenced::MigrationHold);
        assert!(!fenced.ownership_moved(), "still ours: retained unsent");
    }

    /// SabioAstra, P6a item 2: a handover begins before the reservation.
    /// Ownership is still old, but no direct admission is granted: the
    /// reservation is fenced (nothing spent), and the refusal says the entry
    /// is moving, so no correction is written either.
    #[test]
    fn a_reservation_after_a_handover_began_is_fenced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let f = flag(&path);
        let (_file, s) = store();
        let pass = begin(&f, &s, 100, K).unwrap();
        let mut driver = FlagStore::open(&path).unwrap();
        driver
            .begin(
                &crate::engine_flag::key(K),
                Engine::New,
                crate::engine_flag::now(),
                60_000,
            )
            .unwrap();
        assert_eq!(f.ownership(K).unwrap(), Some((true, 0)), "still old");
        let mut reserved = false;
        let refused = commit(&f, &s, pass, || {
            reserved = true;
            Ok(())
        })
        .unwrap_err();
        assert!(!reserved, "the reservation did not run");
        assert!(refused.downcast_ref::<Fenced>().unwrap().ownership_moved());
    }

    /// SabioAstra, P6a item 3: a send holds its admission from preparation
    /// to its recorded outcome. A handover cannot reach rest meanwhile, so
    /// a late outcome is recorded under the same ownership; once the send
    /// is done, the handover proceeds.
    #[test]
    fn a_send_in_progress_holds_a_handover_until_its_outcome_is_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let f = flag(&path);
        let (_file, s) = store();
        let pass = begin(&f, &s, 100, K).unwrap();
        let sending = admit(&f, &s, pass).unwrap();
        let mut driver = FlagStore::open(&path).unwrap();
        let now = crate::engine_flag::now();
        let h = driver
            .begin(&crate::engine_flag::key(K), Engine::New, now, 60_000)
            .unwrap();
        assert!(
            driver.at_rest(&h.id, now).is_err(),
            "no rest while the send is in progress"
        );
        // A hold set during the send does not stop its outcome: it drains.
        set_hold(&s, 100, K, Some("migrating"), 1).unwrap();
        drop(sending);
        driver.at_rest(&h.id, now).unwrap();
    }

    /// A handover in progress is reported as fencing production.
    #[test]
    fn status_reports_a_handover_in_progress_as_not_producing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let f = flag(&path);
        let (_file, s) = store();
        let mut driver = FlagStore::open(&path).unwrap();
        driver
            .begin(
                &crate::engine_flag::key(K),
                Engine::New,
                crate::engine_flag::now(),
                60_000,
            )
            .unwrap();
        let v = status(&f, &s, 100, K).unwrap();
        assert_eq!(v["producer_engine"], "old");
        assert_eq!(v["fence"]["handover_in_progress"], true);
        assert_eq!(v["fence"]["producing"], false);
    }

    /// SabioAstra r2 #1842-2: the worker's admission is held through its
    /// final accounting, so a handover cannot reach rest before the outcome
    /// is recorded; a hold refusal is recorded known-unsent only under a
    /// direct admission at the pass's owner revision.
    #[test]
    fn a_worker_admission_holds_rest_through_its_final_accounting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let f = flag(&path);
        let (_file, s) = store();
        let pass = begin(&f, &s, 100, K).unwrap();
        let admitted = admit_worker(&f, &s, pass).unwrap();
        assert!(matches!(admitted, WorkerAdmission::Admitted { .. }));
        let mut driver = FlagStore::open(&path).unwrap();
        let now = crate::engine_flag::now();
        let h = driver
            .begin(&crate::engine_flag::key(K), Engine::New, now, 60_000)
            .unwrap();
        // The barrier: until the worker has written its outcome and dropped
        // the admission, rest waits.
        assert!(driver.at_rest(&h.id, now).is_err());
        let accounted = Ok(admitted);
        assert_eq!(
            worker_return_phase(Some(&accounted), &Ok(())),
            Some("uncertain")
        );
        assert!(driver.at_rest(&h.id, now).is_err());
        drop(accounted);
        driver.at_rest(&h.id, now).unwrap();
        // A stale worker after the handover began writes nothing.
        let stale = admit_worker(&f, &s, pass).unwrap();
        assert!(matches!(stale, WorkerAdmission::Moved));
        assert_eq!(
            worker_return_phase(Some(&Ok(stale)), &Err(Fenced::OwnedElsewhere.into())),
            None
        );
    }

    #[test]
    fn a_held_worker_records_unsent_only_while_the_entry_is_still_ours() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let f = flag(&path);
        let (_file, s) = store();
        let pass = begin(&f, &s, 100, K).unwrap();
        fence_hold(&s);
        let held = admit_worker(&f, &s, pass).unwrap();
        assert!(matches!(held, WorkerAdmission::HeldUnsent { .. }));
        // The known-unsent correction is written under that admission:
        // no handover reaches rest meanwhile.
        let mut driver = FlagStore::open(&path).unwrap();
        let now = crate::engine_flag::now();
        let h = driver
            .begin(&crate::engine_flag::key(K), Engine::New, now, 60_000)
            .unwrap();
        assert!(driver.at_rest(&h.id, now).is_err());
        let held = Ok(held);
        assert_eq!(
            worker_return_phase(Some(&held), &Err(Fenced::MigrationHold.into())),
            Some("retained_unsent")
        );
        drop(held);
        driver.abort(&h.id, "test", now).unwrap();
        set_hold(&s, 100, K, None, 2).unwrap();
        // Old -> new -> old under a stale pass: nothing is corrected.
        flip(&path, Engine::New);
        flip(&path, Engine::Old);
        let moved = admit_worker(&f, &s, pass).unwrap();
        assert!(matches!(moved, WorkerAdmission::Moved));
        assert_eq!(
            worker_return_phase(
                Some(&Ok(moved)),
                &Err(anyhow::Error::new(crate::store::WorkflowReturnSuperseded))
            ),
            None
        );
        // Held and moved: still nothing.
        fence_hold(&s);
        flip(&path, Engine::New);
        flip(&path, Engine::Old);
        assert!(matches!(
            admit_worker(&f, &s, pass).unwrap(),
            WorkerAdmission::Moved
        ));
    }

    #[test]
    fn the_final_accounting_of_an_admitted_worker_keeps_the_old_rules() {
        let none = None;
        let superseded = Err(anyhow::Error::new(crate::store::WorkflowReturnSuperseded));
        assert_eq!(
            worker_return_phase(none, &superseded),
            Some("retained_unsent")
        );
        assert_eq!(
            worker_return_phase(None, &Err(anyhow::anyhow!("lost"))),
            Some("uncertain")
        );
        assert_eq!(
            worker_return_phase(None, &Err(Fenced::HoldChanged.into())),
            Some("retained_unsent")
        );
        assert_eq!(
            worker_return_phase(None, &Err(Fenced::EpochChanged { began: 1, now: 2 }.into())),
            None
        );
        assert_eq!(
            worker_return_phase(Some(&Err(anyhow::anyhow!("flag unreadable"))), &Ok(())),
            None
        );
    }
}
