//! The conditional atomic module commit (#1823, heartbeat design §9.2): a
//! module's record, an optional original and its budget charge are written
//! together or not at all, only while every expectation of the poll holds;
//! the record moves with the conversation in a handover.

mod common;

use common::{Sim, c, caps, config};
use daimon_core::engine::{
    BudgetCharge, Incoming, ModuleCommit, ModuleExpect, ModuleRefusal, ModuleSet,
};
use daimon_core::model::{Audience, Author, InputKind, ReturnAddress, Surface};
use daimon_core::{CoreConfig, CoreError, Store};
use serde_json::json;

const M: &str = "attention";

fn spaced(space: &str) -> CoreConfig {
    CoreConfig {
        id_space: space.into(),
        ..config()
    }
}

fn expect(revision: u64, epoch: u64) -> ModuleExpect {
    ModuleExpect {
        record_revision: revision,
        ownership_epoch: epoch,
        config_digest: "cfg1".into(),
        control_generation: 0,
        pending_batch: None,
    }
}

fn set(body: serde_json::Value, pending: Option<&str>) -> ModuleSet {
    ModuleSet {
        config_digest: "cfg1".into(),
        control_generation: 0,
        pending_batch: pending.map(str::to_string),
        body,
    }
}

fn offer(conv: &str, key: &str) -> Incoming {
    Incoming {
        conversation: c(conv),
        author: Author::Module { name: M.into() },
        surface: Surface::Internal,
        kind: InputKind::Text,
        text: format!("[attention] {key}"),
        attachments: Vec::new(),
        return_address: ReturnAddress {
            surface: Surface::Internal,
            conversation: conv.into(),
            message: None,
        },
        audience: Audience::Everyone,
        dedup: Some(format!("attention:{key}")),
        envelope: None,
        wake: daimon_core::model::WakeClass::Routine,
    }
}

fn commit(
    expect: ModuleExpect,
    epoch: u64,
    set: ModuleSet,
    original: Option<Incoming>,
    charge: Option<BudgetCharge>,
) -> ModuleCommit {
    ModuleCommit {
        conversation: c("t"),
        module: M.into(),
        expect,
        ownership_epoch: epoch,
        set,
        original,
        charge,
    }
}

fn originals(s: &Sim) -> usize {
    s.obs()
        .originals
        .iter()
        .filter(|o| matches!(o.author, Author::Module { .. }))
        .count()
}

fn refusal(r: Result<daimon_core::engine::ModuleCommitted, CoreError>) -> ModuleRefusal {
    match r {
        Err(CoreError::ModuleRefused(r)) => r,
        other => panic!("not refused: {other:?}"),
    }
}

/// Creates the record (a state-only first commit); returns its revision.
fn init(s: &mut Sim) -> u64 {
    let t = s.t();
    s.core
        .commit_module(t, commit(expect(0, 1), 1, set(json!({}), None), None, None))
        .unwrap()
        .record_revision
}

fn sim() -> Sim {
    let mut s = Sim::with(config(), Store::memory().unwrap(), caps());
    s.conversation("t", "alpha");
    s
}

#[test]
fn a_state_only_commit_is_kept_and_versioned() {
    let mut s = sim();
    assert!(s.core.module_record(&c("t"), M).is_none());
    let t = s.t();
    let done = s
        .core
        .commit_module(
            t,
            commit(expect(0, 1), 1, set(json!({"cursor": 3}), None), None, None),
        )
        .unwrap();
    assert_eq!(done.record_revision, 1);
    assert_eq!(done.original, None);
    let r = s.core.module_record(&c("t"), M).unwrap();
    assert_eq!((r.revision, r.ownership_epoch), (1, 1));
    assert_eq!(r.body, json!({"cursor": 3}));
    assert_eq!(originals(&s), 0);
    // The next commit expects revision 1.
    let t = s.t();
    let done = s
        .core
        .commit_module(
            t,
            commit(expect(1, 1), 1, set(json!({"cursor": 4}), None), None, None),
        )
        .unwrap();
    assert_eq!(done.record_revision, 2);
}

#[test]
fn every_stale_expectation_refuses_the_whole_commit() {
    let mut s = sim();
    let t = s.t();
    s.core
        .commit_module(
            t,
            commit(
                expect(0, 2),
                2,
                set(json!({"v": 1}), Some("b1")),
                None,
                None,
            ),
        )
        .unwrap();
    let base = || ModuleExpect {
        pending_batch: Some("b1".into()),
        ..expect(1, 2)
    };
    let cases: Vec<(ModuleExpect, u64, &str)> = vec![
        (
            ModuleExpect {
                record_revision: 0,
                ..base()
            },
            2,
            "revision",
        ),
        // The ownership changed while the poll ran.
        (base(), 3, "ownership"),
        // The record was written under a later ownership than this commit.
        (
            ModuleExpect {
                ownership_epoch: 1,
                ..base()
            },
            1,
            "older ownership",
        ),
        (
            ModuleExpect {
                config_digest: "cfg0".into(),
                ..base()
            },
            2,
            "config",
        ),
        (
            ModuleExpect {
                control_generation: 7,
                ..base()
            },
            2,
            "controls",
        ),
        (
            ModuleExpect {
                pending_batch: None,
                ..base()
            },
            2,
            "pending",
        ),
    ];
    for (e, epoch, what) in cases {
        let t = s.t();
        let r = refusal(s.core.commit_module(
            t,
            commit(
                e,
                epoch,
                set(json!({"v": 2}), None),
                Some(offer("t", what)),
                None,
            ),
        ));
        let expected = match what {
            "revision" => matches!(
                r,
                ModuleRefusal::StaleRevision {
                    expected: 0,
                    found: 1
                }
            ),
            "ownership" | "older ownership" => matches!(r, ModuleRefusal::StaleOwnership { .. }),
            "config" => r == ModuleRefusal::StaleConfig,
            "controls" => matches!(
                r,
                ModuleRefusal::StaleControls {
                    expected: 7,
                    found: 0
                }
            ),
            _ => r == ModuleRefusal::StalePendingBatch,
        };
        assert!(expected, "{what}: {r:?}");
        assert_eq!(originals(&s), 0, "{what}: an original was admitted");
        let rec = s.core.module_record(&c("t"), M).unwrap();
        assert_eq!(
            (rec.revision, rec.body.clone()),
            (1, json!({"v": 1})),
            "{what}"
        );
    }
    // The fresh expectation commits.
    let t = s.t();
    s.core
        .commit_module(t, commit(base(), 2, set(json!({"v": 2}), None), None, None))
        .unwrap();
}

#[test]
fn the_original_and_the_record_are_committed_together() {
    let mut s = sim();
    let first = init(&mut s);
    let t = s.t();
    let done = s
        .core
        .commit_module(
            t,
            commit(
                expect(first, 1),
                1,
                set(json!({"cursor": 1}), Some("b1")),
                Some(offer("t", "e1")),
                None,
            ),
        )
        .unwrap();
    let (id, duplicate) = done.original.clone().unwrap();
    assert!(!duplicate);
    assert_eq!(s.original(&id).dedup.as_deref(), Some("attention:e1"));
    let r = s.core.module_record(&c("t"), M).unwrap();
    assert_eq!(r.pending_batch.as_deref(), Some("b1"));
    // The same key again is the same original: nothing new, nothing charged.
    let t = s.t();
    let again = s
        .core
        .commit_module(
            t,
            commit(
                ModuleExpect {
                    pending_batch: Some("b1".into()),
                    ..expect(first + 1, 1)
                },
                1,
                set(json!({"cursor": 1}), Some("b1")),
                Some(offer("t", "e1")),
                Some(BudgetCharge {
                    limit: 1,
                    window_ms: 60_000,
                }),
            ),
        )
        .unwrap();
    assert_eq!(again.original, Some((id, true)));
    assert!(s.core.module_record(&c("t"), M).unwrap().charges.is_empty());
    assert_eq!(originals(&s), 1);
}

#[test]
fn a_spent_budget_refuses_the_original_and_the_record() {
    let mut s = sim();
    let charge = Some(BudgetCharge {
        limit: 2,
        window_ms: 3_600_000,
    });
    let mut revision = init(&mut s);
    for key in ["a", "b"] {
        let t = s.t();
        let done = s
            .core
            .commit_module(
                t,
                commit(
                    expect(revision, 1),
                    1,
                    set(json!({"last": key}), None),
                    Some(offer("t", key)),
                    charge,
                ),
            )
            .unwrap();
        revision = done.record_revision;
    }
    let t = s.t();
    let r = refusal(s.core.commit_module(
        t,
        commit(
            expect(revision, 1),
            1,
            set(json!({"last": "c"}), None),
            Some(offer("t", "c")),
            charge,
        ),
    ));
    assert_eq!(r, ModuleRefusal::Throttled { limit: 2 });
    assert_eq!(originals(&s), 2, "the third original was rolled back");
    let rec = s.core.module_record(&c("t"), M).unwrap();
    assert_eq!(rec.body, json!({"last": "b"}));
    assert_eq!(rec.charges.len(), 2);
    // A state-only commit is never throttled.
    let t = s.t();
    let done = s
        .core
        .commit_module(
            t,
            commit(
                expect(revision, 1),
                1,
                set(json!({"backlog": ["c"]}), None),
                None,
                charge,
            ),
        )
        .unwrap();
    revision = done.record_revision;
    // An hour later the window has room again.
    s.advance(3_600_000);
    let t = s.t();
    s.core
        .commit_module(
            t,
            commit(
                expect(revision, 1),
                1,
                set(json!({"last": "c"}), None),
                Some(offer("t", "c")),
                charge,
            ),
        )
        .unwrap();
    assert_eq!(originals(&s), 3);
    assert_eq!(s.core.module_record(&c("t"), M).unwrap().charges.len(), 1);
}

#[test]
fn a_failed_write_rolls_back_both_and_a_retry_lands_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("t", "alpha");
    let first = init(&mut s);
    s.core.inject_commit_failures(1);
    let t = s.t();
    let c1 = || {
        commit(
            expect(first, 1),
            1,
            set(json!({"cursor": 9}), Some("b9")),
            Some(offer("t", "e9")),
            None,
        )
    };
    let failed = s.core.commit_module(t, c1());
    assert!(matches!(failed, Err(CoreError::Store(_))), "{failed:?}");
    let kept = s.core.module_record(&c("t"), M).unwrap();
    assert_eq!((kept.revision, kept.body), (first, json!({})));
    assert_eq!(originals(&s), 0);
    let t = s.t();
    let done = s.core.commit_module(t, c1()).unwrap();
    assert_eq!(done.record_revision, first + 1);
    // Durable across a restart, the record and its original.
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now);
    s.boot(&sid);
    let r = s.core.module_record(&c("t"), M).unwrap();
    assert_eq!(
        (r.revision, r.body.clone()),
        (first + 1, json!({"cursor": 9}))
    );
    assert_eq!(originals(&s), 1);
}

#[test]
fn malformed_and_oversized_commits_are_refused() {
    let mut s = sim();
    let t = s.t();
    let mut bad = commit(expect(0, 1), 1, set(json!({}), None), None, None);
    bad.module = "Attention!".into();
    assert!(matches!(
        refusal(s.core.commit_module(t, bad)),
        ModuleRefusal::Malformed(_)
    ));
    let t = s.t();
    let other = commit(
        expect(0, 1),
        1,
        set(json!({}), None),
        Some(offer("elsewhere", "x")),
        None,
    );
    assert!(matches!(
        refusal(s.core.commit_module(t, other)),
        ModuleRefusal::Malformed(_)
    ));
    let t = s.t();
    let big = json!({"blob": "x".repeat(daimon_core::engine::MODULE_RECORD_MAX_BYTES)});
    assert!(matches!(
        refusal(
            s.core
                .commit_module(t, commit(expect(0, 1), 1, set(big, None), None, None))
        ),
        ModuleRefusal::RecordTooLarge { .. }
    ));
    let t = s.t();
    assert!(matches!(
        s.core.commit_module(
            t,
            ModuleCommit {
                conversation: c("nowhere"),
                ..commit(expect(0, 1), 1, set(json!({}), None), None, None)
            }
        ),
        Err(CoreError::UnknownConversation(_))
    ));
    assert!(s.core.module_record(&c("t"), M).is_none());
}

/// The record is a conversation document: exported, verified and imported
/// with the conversation; the import replaces the destination's records of
/// that conversation (a stale one of another module is removed).
#[test]
fn the_record_moves_with_the_conversation_in_a_handover() {
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), caps());
    a.conversation("t", "alpha");
    let t = a.t();
    a.core
        .commit_module(
            t,
            commit(
                expect(0, 1),
                1,
                set(json!({"cursor": 41}), None),
                None,
                None,
            ),
        )
        .unwrap();
    let t = a.t();
    a.core.hold_for_handover(t, &c("t"), "out").unwrap();
    let bundle = a.core.export_conversation(&c("t")).unwrap();
    assert!(bundle.docs.get("module").is_some_and(|m| m.len() == 1));

    // The destination holds a dormant copy with stale records.
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    b.conversation("t", "alpha");
    for (module, body) in [("attention", json!({"cursor": 7})), ("other", json!({}))] {
        let t = b.t();
        b.core
            .commit_module(
                t,
                ModuleCommit {
                    module: module.into(),
                    ..commit(expect(0, 1), 1, set(body, None), None, None)
                },
            )
            .unwrap();
    }
    let t = b.t();
    b.core.hold_for_handover(t, &c("t"), "dormant").unwrap();
    let t = b.t();
    b.core.import_conversation(t, &bundle).unwrap();
    assert!(b.core.verify_conversation(&bundle).unwrap().is_empty());
    let r = b.core.module_record(&c("t"), M).unwrap();
    assert_eq!(r.body, json!({"cursor": 41}));
    assert!(
        b.core.module_record(&c("t"), "other").is_none(),
        "a stale record of the destination is removed"
    );
    // The new owner commits under its own (later) ownership epoch.
    let t = b.t();
    b.core
        .commit_module(
            t,
            commit(
                expect(1, 2),
                2,
                set(json!({"cursor": 42}), None),
                None,
                None,
            ),
        )
        .unwrap();
    // A record the bundle does not carry is reported by verify.
    let later = b.core.export_conversation(&c("t")).unwrap();
    assert!(!b.core.verify_conversation(&bundle).unwrap().is_empty());
    assert!(b.core.verify_conversation(&later).unwrap().is_empty());
}

/// The first write creates the record, state-only, with nothing pending
/// and control generation 0 (#1823 review): a poll cannot create it with an
/// original or under an expectation nothing established.
#[test]
fn the_first_write_is_a_state_only_creation() {
    let mut s = sim();
    let t = s.t();
    assert!(matches!(
        refusal(s.core.commit_module(
            t,
            commit(
                expect(0, 1),
                1,
                set(json!({}), None),
                Some(offer("t", "e")),
                None
            )
        )),
        ModuleRefusal::Malformed(_)
    ));
    let t = s.t();
    assert_eq!(
        refusal(s.core.commit_module(
            t,
            commit(
                ModuleExpect {
                    pending_batch: Some("b0".into()),
                    ..expect(0, 1)
                },
                1,
                set(json!({}), None),
                None,
                None
            )
        )),
        ModuleRefusal::StalePendingBatch
    );
    let t = s.t();
    assert_eq!(
        refusal(s.core.commit_module(
            t,
            commit(
                ModuleExpect {
                    control_generation: 3,
                    ..expect(0, 1)
                },
                1,
                set(json!({}), None),
                None,
                None
            )
        )),
        ModuleRefusal::StaleControls {
            expected: 3,
            found: 0
        }
    );
    assert!(s.core.module_record(&c("t"), M).is_none());
    assert_eq!(originals(&s), 0);
}

/// A control change while a poll runs: the poll read revision 1 under
/// control generation 0; the owner paused (generation 1, revision 2); the
/// poll's commit is refused and nothing it offered is admitted.
#[test]
fn a_control_change_during_a_poll_refuses_the_polls_commit() {
    let mut s = sim();
    let polled = init(&mut s);
    let t = s.t();
    s.core
        .commit_module(
            t,
            commit(
                expect(polled, 1),
                1,
                ModuleSet {
                    control_generation: 1,
                    ..set(json!({"paused": true}), None)
                },
                None,
                None,
            ),
        )
        .unwrap();
    let t = s.t();
    assert!(matches!(
        refusal(s.core.commit_module(
            t,
            commit(
                expect(polled, 1),
                1,
                set(json!({"cursor": 5}), None),
                Some(offer("t", "late")),
                None
            )
        )),
        ModuleRefusal::StaleRevision { .. }
    ));
    let t = s.t();
    assert_eq!(
        refusal(s.core.commit_module(
            t,
            commit(
                expect(polled + 1, 1),
                1,
                set(json!({"cursor": 5}), None),
                Some(offer("t", "late")),
                None
            )
        )),
        ModuleRefusal::StaleControls {
            expected: 0,
            found: 1
        }
    );
    assert_eq!(originals(&s), 0);
    assert_eq!(
        s.core.module_record(&c("t"), M).unwrap().body,
        json!({"paused": true})
    );
}

/// A budget the kept charges cannot enforce is refused before anything is
/// admitted: a limit over 1,024 or of 0, a window of 0 ms (#1823 review).
#[test]
fn an_unsupported_budget_is_refused() {
    let mut s = sim();
    let revision = init(&mut s);
    for (limit, window_ms) in [(1_025, 3_600_000), (0, 3_600_000), (12, 0)] {
        let t = s.t();
        assert!(
            matches!(
                refusal(s.core.commit_module(
                    t,
                    commit(
                        expect(revision, 1),
                        1,
                        set(json!({}), None),
                        Some(offer("t", "x")),
                        Some(BudgetCharge { limit, window_ms })
                    )
                )),
                ModuleRefusal::Malformed(_)
            ),
            "limit {limit}, window {window_ms}"
        );
    }
    assert_eq!(originals(&s), 0);
    // The largest supported limit is enforced.
    let charge = Some(BudgetCharge {
        limit: 1_024,
        window_ms: 3_600_000,
    });
    let mut revision = revision;
    for i in 0..1_024 {
        let t = s.t();
        revision = s
            .core
            .commit_module(
                t,
                commit(
                    expect(revision, 1),
                    1,
                    set(json!({}), None),
                    Some(offer("t", &format!("k{i}"))),
                    charge,
                ),
            )
            .unwrap()
            .record_revision;
    }
    let t = s.t();
    assert_eq!(
        refusal(s.core.commit_module(
            t,
            commit(
                expect(revision, 1),
                1,
                set(json!({}), None),
                Some(offer("t", "over")),
                charge
            )
        )),
        ModuleRefusal::Throttled { limit: 1_024 }
    );
}

/// A charge made at timestamp 0 counts until its window has passed.
#[test]
fn a_charge_at_time_zero_counts_for_its_whole_window() {
    let mut s = sim();
    let mut revision = init(&mut s);
    let charge = Some(BudgetCharge {
        limit: 1,
        window_ms: 3_600_000,
    });
    revision = s
        .core
        .commit_module(
            daimon_core::ids::Timestamp(0),
            commit(
                expect(revision, 1),
                1,
                set(json!({}), None),
                Some(offer("t", "zero")),
                charge,
            ),
        )
        .unwrap()
        .record_revision;
    assert_eq!(
        s.core.module_record(&c("t"), M).unwrap().charges,
        vec![daimon_core::ids::Timestamp(0)]
    );
    assert_eq!(
        refusal(s.core.commit_module(
            daimon_core::ids::Timestamp(1_000),
            commit(
                expect(revision, 1),
                1,
                set(json!({}), None),
                Some(offer("t", "one")),
                charge
            )
        )),
        ModuleRefusal::Throttled { limit: 1 }
    );
    s.core
        .commit_module(
            daimon_core::ids::Timestamp(3_600_000),
            commit(
                expect(revision, 1),
                1,
                set(json!({}), None),
                Some(offer("t", "one")),
                charge,
            ),
        )
        .unwrap();
}

/// An import adopts only the bundle's own conversation's records, canonical
/// and bounded (#1823 review): a bundle for `t` carrying a self-consistent
/// record of `u`, or an oversized body, is refused and neither conversation
/// changes.
#[test]
fn an_import_refuses_foreign_or_oversized_module_records() {
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), caps());
    a.conversation("t", "alpha");
    init(&mut a);
    let t = a.t();
    a.core.hold_for_handover(t, &c("t"), "out").unwrap();
    let bundle = a.core.export_conversation(&c("t")).unwrap();
    let mine = bundle.docs["module"]["attention@t"].clone();

    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    b.conversation("t", "alpha");
    b.conversation("u", "beta");
    let t = b.t();
    b.core.hold_for_handover(t, &c("t"), "dormant").unwrap();
    let before_t = b.core.export_conversation(&c("t")).unwrap();
    let before_u = b.core.export_conversation(&c("u")).unwrap();

    let mut foreign = mine.clone();
    foreign["conversation"] = json!("u");
    let mut big = mine.clone();
    big["body"] = json!({"blob": "x".repeat(daimon_core::engine::MODULE_RECORD_MAX_BYTES)});
    for (id, body) in [("attention@u", foreign), ("attention@t", big)] {
        let mut docs = bundle.docs.clone();
        docs.get_mut("module").unwrap().insert(id.into(), body);
        let tampered = daimon_core::engine::ConversationBundle::new(c("t"), docs);
        assert!(tampered.intact());
        let t = b.t();
        assert!(
            matches!(
                b.core.import_conversation(t, &tampered),
                Err(CoreError::Import(_))
            ),
            "{id}"
        );
        assert!(
            b.core.verify_conversation(&before_t).unwrap().is_empty(),
            "{id}: t unchanged"
        );
        assert!(
            b.core.verify_conversation(&before_u).unwrap().is_empty(),
            "{id}: u unchanged"
        );
        assert!(b.core.module_record(&c("u"), M).is_none());
    }
    // The intact bundle imports.
    let t = b.t();
    b.core.import_conversation(t, &bundle).unwrap();
    assert!(b.core.verify_conversation(&bundle).unwrap().is_empty());
}
