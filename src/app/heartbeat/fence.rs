//! When the Gateway's heartbeat may produce (#1823, design §9.4 step 1).
//!
//! Every heartbeat pass (the scheduled tick with its mailbox observation and
//! admission, lane recovery, delivery recovery and terminal recovery) and
//! every owner action that mutates producer state (rebind-inbox) runs only
//! while the conversation has an entry, which takes its batches from the
//! journal (`new_core::journal_heartbeat`), and while no migration hold is set.
//!
//! The migration hold is a separate owner record: it stops every pass without
//! touching the owner's global and lane pauses, which are restored exactly when
//! it is released. The producer moves to the core's attention module only
//! through it: the hold stops the Gateway before the module produces for that
//! conversation. So each write of a pass is checked against the hold at commit,
//! and work that goes on past a write holds a reservation in the flag store:
//! the hold says that it is stopped once none is left.
//!
//! With no engine flag there is no entry to ask about, and only the hold counts.

use super::*;
use crate::engine_flag::{ConfirmGuard, EngineFlag};

/// Why a pass or a write was fenced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Fenced {
    /// The migration hold is set.
    MigrationHold,
    /// The migration hold was set (and perhaps released) since the pass
    /// began: its work is discarded.
    HoldChanged,
    /// No entry has the conversation: nobody would take the batch.
    NotServed,
}

impl std::fmt::Display for Fenced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::MigrationHold => "Heartbeat migration hold is set",
            Self::HoldChanged => {
                "The heartbeat migration hold changed during the pass; its result is discarded"
            }
            Self::NotServed => "Nobody serves this conversation; its heartbeat does nothing",
        })
    }
}

impl std::error::Error for Fenced {}

/// What a pass began under: the migration hold's generation, which every set
/// and release increments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pass {
    hold: u64,
    human: i64,
    entry: SessionKey,
}

/// Serializes every fenced check-and-write with every migration hold
/// change in this process (#1823 review): a hold set while a pass runs is
/// seen by the pass's next write, never raced by it.
static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn writes() -> std::sync::MutexGuard<'static, ()> {
    WRITES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether an entry has the conversation; with no flag nobody can tell.
fn served(flag: &EngineFlag, entry: SessionKey) -> Result<bool> {
    Ok(!flag.enabled() || flag.foreign(entry)?)
}

/// What a pass may begin under: `Err` when held or not served (the pass does
/// nothing, consumes no check, moves no cursor).
pub(crate) fn begin(
    flag: &EngineFlag,
    store: &crate::store::Store,
    human: i64,
    entry: SessionKey,
) -> Result<Pass> {
    let _writes = writes();
    if store.heartbeat_migration_hold(human, entry)?.is_some() {
        return Err(Fenced::MigrationHold.into());
    }
    if !served(flag, entry)? {
        return Err(Fenced::NotServed.into());
    }
    let hold = store.heartbeat_migration_hold_generation(human, entry)?;
    Ok(Pass { hold, human, entry })
}

/// Under [`WRITES`]: a reservation of the conversation, and the same hold
/// generation (no hold set) as when the pass began.
fn check<'a>(
    flag: &'a EngineFlag,
    store: &crate::store::Store,
    pass: Pass,
) -> Result<Option<ConfirmGuard<'a>>> {
    let admitted = flag.reserve(pass.entry)?;
    if admitted.is_none() && flag.enabled() {
        return Err(Fenced::NotServed.into());
    }
    if store
        .heartbeat_migration_hold(pass.human, pass.entry)?
        .is_some()
    {
        return Err(Fenced::MigrationHold.into());
    }
    if store.heartbeat_migration_hold_generation(pass.human, pass.entry)? != pass.hold {
        return Err(Fenced::HoldChanged.into());
    }
    Ok(admitted)
}

/// Runs one write of a pass, under a reservation held through it, only if the
/// hold is still as the pass began.
pub(crate) fn commit<T>(
    flag: &EngineFlag,
    store: &crate::store::Store,
    pass: Pass,
    write: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let _writes = writes();
    let _admitted = check(flag, store, pass)?;
    write()
}

/// The reservation of work that continues past this call (a send and its
/// outcome, a batch's way to the journal), taken only under the pass's hold
/// generation; `None` with no engine flag. A hold set meanwhile stops the next
/// pass, and work already started drains with its actual outcome.
pub(crate) fn admit<'a>(
    flag: &'a EngineFlag,
    store: &crate::store::Store,
    pass: Pass,
) -> Result<Option<ConfirmGuard<'a>>> {
    let _writes = writes();
    check(flag, store, pass)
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

/// The fence as status shows it.
pub(crate) fn status(
    flag: &EngineFlag,
    store: &crate::store::Store,
    human: i64,
    entry: SessionKey,
) -> Result<Value> {
    let hold = store.heartbeat_migration_hold(human, entry)?;
    let in_flight = flag.admissions_held(entry)?;
    let served = flag.enabled() && served(flag, entry)?;
    Ok(serde_json::json!({
        "fence": {
            "served": served,
            "hold_generation": store.heartbeat_migration_hold_generation(human, entry)?,
            "in_flight": in_flight,
            "producing": served && hold.is_none(),
            // Stopped only once held and drained (review r3): no reservation
            // of this Gateway is left on the entry.
            "stopped": hold.is_some() && in_flight == 0,
        },
        "migration_hold": hold,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_flag::EngineFlagConfig;
    use daimon_engine_flag::{Engine, FlagStore};

    const K: SessionKey = SessionKey {
        chat_id: -1001,
        thread_id: 1,
    };

    /// A flag whose entry has the conversation, or has not yet.
    fn flag(dir: &std::path::Path, served: bool) -> EngineFlag {
        let store = dir.join("flag.sqlite");
        let flag = EngineFlag::open(Some(&EngineFlagConfig {
            store: store.clone(),
            cross_engine: false,
            doors: Default::default(),
            global_stop: None,
            goes_on: Default::default(),
            new_topic_door: None,
        }))
        .unwrap();
        if served {
            let (key, now) = (crate::engine_flag::key(K), crate::engine_flag::now());
            let mut driver = FlagStore::open(&store).unwrap();
            driver.assign(&key, Engine::New, now).unwrap();
        }
        flag
    }

    fn store() -> (tempfile::NamedTempFile, crate::store::Store) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store =
            crate::store::Store::open(file.path(), &[100], &crate::app::tests::sample_defaults())
                .unwrap();
        (file, store)
    }

    fn why(error: &anyhow::Error) -> Option<&Fenced> {
        error.downcast_ref()
    }

    /// Nobody would take a batch of a conversation that no entry has: no pass
    /// begins, and status says so. Once one has it, it produces.
    #[test]
    fn a_pass_begins_only_where_an_entry_has_the_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let (_file, s) = store();
        let f = flag(dir.path(), false);
        let none = begin(&f, &s, 100, K).unwrap_err();
        assert_eq!(why(&none), Some(&Fenced::NotServed));
        let v = status(&f, &s, 100, K).unwrap();
        assert_eq!(v["fence"]["served"], false);
        assert_eq!(v["fence"]["producing"], false);

        let f = flag(dir.path(), true);
        let pass = begin(&f, &s, 100, K).unwrap();
        assert_eq!(commit(&f, &s, pass, || Ok(7)).unwrap(), 7);
        let v = status(&f, &s, 100, K).unwrap();
        assert_eq!(v["fence"]["producing"], true);
        set_hold(&s, 100, K, Some("cutover"), 1).unwrap();
        let v = status(&f, &s, 100, K).unwrap();
        assert_eq!(v["fence"]["producing"], false);
        let held = begin(&f, &s, 100, K).unwrap_err();
        assert_eq!(why(&held), Some(&Fenced::MigrationHold));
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

    /// Every flag configuration of a hold test: none, and one with an entry.
    fn flags(dir: &std::path::Path) -> Vec<(&'static str, EngineFlag)> {
        vec![
            ("disabled", EngineFlag::disabled()),
            ("served", flag(dir, true)),
        ]
    }

    /// SabioAstra, P6a item 1: a pass began, its inbox read is
    /// slow; the hold is set meanwhile; the read's finish is refused. The other interleaving: hold set and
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

    /// A delivery selected by a pass is not admitted once the hold is set, and
    /// one admitted before drains: stopped is said only after it.
    #[test]
    fn work_admitted_before_the_hold_drains_before_it_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let f = flag(dir.path(), true);
        let (_file, s) = store();
        let pass = begin(&f, &s, 100, K).unwrap();
        let sending = admit(&f, &s, pass).unwrap();
        assert!(sending.is_some());
        set_hold(&s, 100, K, Some("migrating"), 1).unwrap();
        let held = admit(&f, &s, pass).map(|_| ()).unwrap_err();
        assert_eq!(why(&held), Some(&Fenced::MigrationHold));
        let v = status(&f, &s, 100, K).unwrap();
        assert_eq!(
            (&v["fence"]["in_flight"], &v["fence"]["stopped"]),
            (&1.into(), &false.into())
        );
        drop(sending);
        let v = status(&f, &s, 100, K).unwrap();
        assert_eq!(v["fence"]["stopped"], true);
    }
}
