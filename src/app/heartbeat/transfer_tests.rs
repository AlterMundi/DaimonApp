//! The old engine's transfer commands against a real flag store (#1823 P6b).
use super::*;
use crate::engine_flag::EngineFlagConfig;
use crate::store::HeartbeatCommand;
use daimon_engine_flag::{Engine, FlagStore, WriterEvidence};

const K: SessionKey = SessionKey {
    chat_id: -1001,
    thread_id: 1,
};

struct Rig {
    _dir: tempfile::TempDir,
    _file: tempfile::NamedTempFile,
    path: std::path::PathBuf,
    out: std::path::PathBuf,
    flag: EngineFlag,
    store: Store,
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let flag = EngineFlag::open(Some(&EngineFlagConfig {
        store: path.clone(),
        topics: vec![crate::engine_flag::key(K).as_str().to_string()],
        cross_engine: false,
        doors: Default::default(),
    }))
    .unwrap();
    let file = tempfile::NamedTempFile::new().unwrap();
    let store = Store::open(file.path(), &[100], &crate::app::tests::sample_defaults()).unwrap();
    store
        .ensure_session(K, 100, &crate::app::tests::sample_defaults())
        .unwrap();
    store.set_session_codex_thread(K, "native").unwrap();
    store.configure_test_heartbeat_producer(100, K);
    let out = dir.path().join("out");
    std::fs::create_dir(&out).unwrap();
    Rig {
        _dir: dir,
        _file: file,
        path,
        out,
        flag,
        store,
    }
}

/// Moves the entry to `to` through a whole handover.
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

fn hold(r: &Rig) {
    super::super::fence::set_hold(&r.store, 100, K, Some("cutover"), 1).unwrap();
}

fn now() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc::now()
}

fn owner_revision(path: &std::path::Path) -> u64 {
    FlagStore::open(path)
        .unwrap()
        .owner(&crate::engine_flag::key(K))
        .unwrap()
        .revision
}

/// Publishing and exporting need the migration hold; the export needs the
/// engine drained (no admission of it in flight) and the entry its own;
/// the files it writes are what it recorded.
#[test]
fn the_export_needs_the_hold_a_drained_engine_and_the_entry() {
    let r = rig();
    let refused = publish(&r.flag, &r.store, 100, K, 1).unwrap_err();
    assert!(
        refused.to_string().contains("migration-hold"),
        "{refused:#}"
    );
    hold(&r);
    let file = r.out.join("inv.json");
    assert!(
        export(&r.flag, &r.store, 100, K, &file, now()).is_err(),
        "no hold published"
    );
    let published = publish(&r.flag, &r.store, 100, K, 1).unwrap();
    let generation = r.store.heartbeat_migration_hold_generation(100, K).unwrap();
    assert_eq!(published["published"]["generation"], json!(generation));
    // Publishing the same hold again is the same publication.
    publish(&r.flag, &r.store, 100, K, 2).unwrap();
    // Work admitted before the hold is still in flight: not drained.
    let route = r.flag.try_direct(K).unwrap();
    let held = r.flag.confirm_on_drop(route);
    let refused = export(&r.flag, &r.store, 100, K, &file, now()).unwrap_err();
    assert!(refused.to_string().contains("in flight"), "{refused:#}");
    drop(held);
    let out = export(&r.flag, &r.store, 100, K, &file, now()).unwrap();
    let bytes = std::fs::read(&file).unwrap();
    assert_eq!(out["digest"], json!(crate::store::transfer_digest(&bytes)));
    assert_eq!(out["owner_revision"], json!(owner_revision(&r.path)));
    assert!(out["inbox"].is_null(), "no inbox configured");
    let status = command(&r.flag, &r.store, 100, K, "status").unwrap();
    assert_eq!(status["transfer"]["export"]["digest"], out["digest"]);
    assert_eq!(status["producer_hold"]["binding"], out["binding"]);
    // Never over an existing file.
    assert!(export(&r.flag, &r.store, 100, K, &file, now()).is_err());
    // Once the new core owns the entry this engine exports nothing.
    flip(&r.path, Engine::New);
    let moved = export(&r.flag, &r.store, 100, K, &r.out.join("late.json"), now());
    assert!(moved.is_err_and(|e| super::super::fence::is_fenced(&e)));
}

fn reverse(r: &Rig, generation: u64, binding: &str) -> std::path::PathBuf {
    let path = r
        .out
        .join(format!("reverse-{generation}-{}.json", binding.len()));
    std::fs::write(
        &path,
        json!({"schema": "daimon.attention-inventory/v2",
            "conversation": crate::engine_flag::key(K).as_str(), "producer": "new",
            "generation": generation, "binding": binding})
        .to_string(),
    )
    .unwrap();
    path
}

/// After a transfer the old producer resumes only with a verified reverse
/// inventory: while the new core holds the hold taken it cannot be
/// released at all, and once given back it still waits for the reverse.
/// The owner's pauses survive the whole migration.
#[test]
fn both_producers_stay_held_until_a_verified_reverse_and_pauses_survive() {
    let r = rig();
    r.store
        .heartbeat_control(100, K, HeartbeatCommand::Pause)
        .unwrap();
    let paused = |s: &Store| {
        let status = s
            .heartbeat_control(100, K, HeartbeatCommand::Status)
            .unwrap();
        json!([
            status["admission_paused"],
            status["generation"],
            status["lanes"]
        ])
    };
    let before = paused(&r.store);
    assert_eq!(before[0], json!(true), "{before}");
    hold(&r);
    publish(&r.flag, &r.store, 100, K, 1).unwrap();
    let generation = r.store.heartbeat_migration_hold_generation(100, K).unwrap();
    let binding = r.store.heartbeat_transfer_binding(100, K).unwrap();
    export(&r.flag, &r.store, 100, K, &r.out.join("inv.json"), now()).unwrap();
    // Not moved since the export: release would be free (not done here).
    flip(&r.path, Engine::New);
    let mut driver = FlagStore::open(&r.path).unwrap();
    let key = crate::engine_flag::key(K);
    let taken_at = owner_revision(&r.path);
    driver
        .take_hold(
            &key,
            Engine::Old,
            (generation, &binding),
            (Engine::New, taken_at),
            crate::engine_flag::now(),
        )
        .unwrap()
        .unwrap();
    let refused = release(&r.flag, &r.store, 100, K, 3).unwrap_err();
    assert!(
        refused.to_string().contains("both producers"),
        "{refused:#}"
    );
    driver
        .give_back_hold(&key, Engine::Old, (Engine::New, taken_at))
        .unwrap();
    flip(&r.path, Engine::Old);
    // Given back and the entry is ours again: still no reverse inventory.
    assert!(release(&r.flag, &r.store, 100, K, 3).is_err());
    // The reverse inventory must be bound to this hold.
    let wrong = reverse(&r, generation + 1, &binding);
    assert!(import(&r.flag, &r.store, 100, K, &wrong, now()).is_err());
    let file = reverse(&r, generation, &binding);
    import(&r.flag, &r.store, 100, K, &file, now()).unwrap();
    assert!(
        release(&r.flag, &r.store, 100, K, 3).is_err(),
        "not verified"
    );
    verify(&r.store, 100, K, &file, 4).unwrap();
    release(&r.flag, &r.store, 100, K, 5).unwrap();
    assert!(!r.flag.producer_hold(K).unwrap().unwrap().held());
    super::super::fence::set_hold(&r.store, 100, K, None, 6).unwrap();
    assert_eq!(paused(&r.store), before, "the owner's pause survived");
}

/// SabioAstra's probe on #1857 for the real old producer: a bridge pass
/// (the new core owns the conversation, this engine still produces for
/// it) that began before the hold, and one begun after the local hold was
/// cleared by hand while the flag hold stays published, both reach their
/// write and both are refused there: the flag store reserves nothing to a
/// held producer, from publication through release. One old process (the
/// one-old-process rule): every pass and command here runs on the one
/// `EngineFlag` this process opened; a second would release this one's
/// admissions on open.
#[test]
fn a_late_bridge_reservation_of_the_real_producer_is_refused_while_held() {
    use super::super::fence;
    let r = rig();
    flip(&r.path, Engine::New);
    let revision = owner_revision(&r.path);
    // Before the hold the bridge works: a pass begins and writes.
    let early = fence::begin(&r.flag, &r.store, 100, K).unwrap();
    assert!(early.bridge());
    fence::commit(&r.flag, &r.store, early, || Ok(())).unwrap();
    // A pass begins, then the owner holds and publishes the producer hold.
    let late = fence::begin(&r.flag, &r.store, 100, K).unwrap();
    hold(&r);
    publish(&r.flag, &r.store, 100, K, 1).unwrap();
    let refused = fence::commit(&r.flag, &r.store, late, || Ok(())).unwrap_err();
    assert!(fence::is_fenced(&refused), "{refused:#}");
    // The flag store itself refuses the reservation (not only the local
    // hold): nothing is reserved, nothing is left in flight.
    assert_eq!(
        r.flag.bridge_reserve(K, revision).unwrap(),
        Route::Journaled
    );
    assert_eq!(r.flag.admissions_held(K).unwrap(), 0);
    // The local hold cleared by hand, the flag hold still published: a new
    // bridge pass begins, and its write is refused by the flag store alone.
    fence::set_hold(&r.store, 100, K, None, 2).unwrap();
    let after = fence::begin(&r.flag, &r.store, 100, K).unwrap();
    assert!(after.bridge());
    let refused = fence::commit(&r.flag, &r.store, after, || Ok(())).unwrap_err();
    assert!(
        matches!(
            refused.downcast_ref::<fence::Fenced>(),
            Some(fence::Fenced::EpochChanged { .. })
        ),
        "{refused:#}"
    );
    assert_eq!(r.flag.admissions_held(K).unwrap(), 0);
    // Released (ownership never moved since: nothing was exported), the
    // bridge reserves again.
    hold(&r);
    release(&r.flag, &r.store, 100, K, 3).unwrap();
    fence::set_hold(&r.store, 100, K, None, 4).unwrap();
    let resumed = fence::begin(&r.flag, &r.store, 100, K).unwrap();
    fence::commit(&r.flag, &r.store, resumed, || Ok(())).unwrap();
}

/// A release attempted at each step of the reverse transfer is refused
/// until a reverse inventory is verified: while the new core holds the
/// hold taken, after it gave it back but still owns the conversation,
/// while the handover back is in progress (no pass of this engine begins
/// then either), and once back but imported and not verified.
#[test]
fn release_is_refused_at_every_step_of_the_reverse_transfer() {
    use super::super::fence;
    let r = rig();
    hold(&r);
    publish(&r.flag, &r.store, 100, K, 1).unwrap();
    let generation = r.store.heartbeat_migration_hold_generation(100, K).unwrap();
    let binding = r.store.heartbeat_transfer_binding(100, K).unwrap();
    export(&r.flag, &r.store, 100, K, &r.out.join("inv.json"), now()).unwrap();
    flip(&r.path, Engine::New);
    let key = crate::engine_flag::key(K);
    let taken_at = owner_revision(&r.path);
    let mut driver = FlagStore::open(&r.path).unwrap();
    driver
        .take_hold(
            &key,
            Engine::Old,
            (generation, &binding),
            (Engine::New, taken_at),
            crate::engine_flag::now(),
        )
        .unwrap()
        .unwrap();
    let refused = |r: &Rig, at: i64, why: &str| {
        let e = release(&r.flag, &r.store, 100, K, at).unwrap_err();
        assert!(
            e.downcast_ref::<TransferRefusal>().is_some(),
            "{why}: {e:#}"
        );
        assert!(r.flag.producer_hold(K).unwrap().unwrap().held(), "{why}");
    };
    refused(&r, 2, "taken by the new core");
    driver
        .give_back_hold(&key, Engine::Old, (Engine::New, taken_at))
        .unwrap();
    refused(&r, 3, "given back, the new core still owns");
    // The handover back begins: no pass of this engine begins, no release.
    let at = crate::engine_flag::now();
    let back = driver.begin(&key, Engine::Old, at, 60_000).unwrap();
    assert!(fence::begin(&r.flag, &r.store, 100, K).is_err());
    refused(&r, 4, "handover back in progress");
    driver.at_rest(&back.id, at).unwrap();
    driver
        .writer_yielded(&back.id, Some(WriterEvidence::NotDeclared), at)
        .unwrap();
    driver.exported(&back.id, "sha256:bundle", at).unwrap();
    driver.positioned(&back.id, at).unwrap();
    driver.imported(&back.id, at).unwrap();
    driver.verified(&back.id, true, at).unwrap();
    driver.flip(&back.id, at).unwrap();
    driver.release(&back.id, at).unwrap();
    refused(&r, 5, "back, no reverse inventory");
    let file = reverse(&r, generation, &binding);
    import(&r.flag, &r.store, 100, K, &file, now()).unwrap();
    refused(&r, 6, "imported, not verified");
    verify(&r.store, 100, K, &file, 7).unwrap();
    release(&r.flag, &r.store, 100, K, 8).unwrap();
    assert!(!r.flag.producer_hold(K).unwrap().unwrap().held());
}

/// With the flag not engaged (production today) the release is unchanged
/// and no transfer command runs.
#[test]
fn without_the_flag_nothing_changes() {
    let r = rig();
    let flag = EngineFlag::disabled();
    hold(&r);
    assert!(publish(&flag, &r.store, 100, K, 1).is_err());
    release(&flag, &r.store, 100, K, 1).unwrap();
}
