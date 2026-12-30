//! R2/R3 at the flag level (core-spec §5.1, review B1): one durable ingress
//! journal during the handover, the conditional owner and revision write,
//! external-writer evidence, stops and crashes on each side of the flip,
//! and the same on the way back.

use daimon_engine_flag::{
    Admission, ConversationKey, Engine, EntryPoint, FlagError, FlagStore, IngressKind, Owner, Step,
    StopOutcome, WriterEvidence,
};
use serde_json::json;

const LEASE: u64 = 60_000;

fn key() -> ConversationKey {
    ConversationKey::topic(-1001, 7)
}

/// An entry point admits a human message and, when it is direct, confirms
/// it accepted it (as every entry point does).
fn human(store: &mut FlagStore, receiving: Engine, dedup: &str, now: u64) -> Admission {
    let a = store
        .admit(
            &key(),
            receiving,
            EntryPoint::Telegram,
            IngressKind::Human,
            dedup,
            &json!({"text": dedup}),
            now,
        )
        .unwrap();
    if let Admission::Direct { id: admission, .. } = a {
        store.release_direct(admission).unwrap();
    }
    a
}

fn late_return(store: &mut FlagStore, receiving: Engine, dedup: &str, now: u64) -> Admission {
    let a = store
        .admit(
            &key(),
            receiving,
            EntryPoint::SessionRequest,
            IngressKind::Return,
            dedup,
            &json!({"return": dedup}),
            now,
        )
        .unwrap();
    if let Admission::Direct { id: admission, .. } = a {
        store.release_direct(admission).unwrap();
    }
    a
}

/// Runs R2/R3 up to and including the step before the flip.
fn prepare(store: &mut FlagStore, to: Engine, now: u64) -> String {
    let h = store.begin(&key(), to, now, LEASE).unwrap();
    store.at_rest(&h.id, now).unwrap();
    store
        .writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), now)
        .unwrap();
    store.exported(&h.id, "sha256:bundle", now).unwrap();
    store.positioned(&h.id, now).unwrap();
    store.imported(&h.id, now).unwrap();
    store.verified(&h.id, true, now).unwrap();
    h.id
}

/// The engine takes its items and applies them (confirms each).
fn claimed_dedups(store: &mut FlagStore, engine: Engine, now: u64) -> Vec<String> {
    let items = store.claim(engine, now, 100).unwrap();
    for e in &items {
        store.ack(engine, e.seq).unwrap();
    }
    items.into_iter().map(|e| e.dedup).collect()
}

#[test]
fn default_owner_is_the_old_engine_and_ingress_is_direct() {
    let mut s = FlagStore::memory().unwrap();
    assert_eq!(s.owner(&key()).unwrap(), Owner::DEFAULT);
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:1", 1),
        Admission::Direct {
            engine: Engine::Old,
            ..
        }
    ));
    // An entry point of the new engine that receives an item of an old-owned
    // conversation journals it for the owner.
    assert!(matches!(
        human(&mut s, Engine::New, "web:1", 2),
        Admission::Journaled {
            owner: Some(Engine::Old),
            handover: false,
            ..
        }
    ));
    // While it waits, the old engine's own entry points journal too (order).
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:2", 3),
        Admission::Journaled { .. }
    ));
    assert_eq!(claimed_dedups(&mut s, Engine::New, 4), Vec::<String>::new());
    assert_eq!(
        claimed_dedups(&mut s, Engine::Old, 4),
        vec!["web:1", "tg:2"]
    );
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:3", 5),
        Admission::Direct {
            engine: Engine::Old,
            ..
        }
    ));
}

#[test]
fn move_journals_everything_during_the_handover_and_the_incoming_engine_takes_it_after_the_flip() {
    let mut s = FlagStore::memory().unwrap();
    let h = s.begin(&key(), Engine::New, 10, LEASE).unwrap();
    assert_eq!(h.from, Engine::Old);
    // A human message and a late return during the handover: journaled,
    // taken by nobody.
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:10", 11),
        Admission::Journaled { handover: true, .. }
    ));
    assert!(matches!(
        late_return(&mut s, Engine::Old, "ret:1", 12),
        Admission::Journaled { handover: true, .. }
    ));
    assert!(claimed_dedups(&mut s, Engine::Old, 12).is_empty());
    assert!(claimed_dedups(&mut s, Engine::New, 12).is_empty());
    s.at_rest(&h.id, 13).unwrap();
    s.writer_yielded(
        &h.id,
        Some(WriterEvidence::Yielded {
            evidence: "console released".into(),
        }),
        14,
    )
    .unwrap();
    s.exported(&h.id, "sha256:x", 15).unwrap();
    let p = s.positioned(&h.id, 16).unwrap();
    assert_eq!(p.position, Some(0));
    s.imported(&h.id, 17).unwrap();
    s.verified(&h.id, true, 18).unwrap();
    // Exactly at the flip.
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:11", 19),
        Admission::Journaled { .. }
    ));
    let owner = s.flip(&h.id, || 19).unwrap();
    assert_eq!(
        owner,
        Owner {
            engine: Some(Engine::New),
            revision: 1,
            position: 0
        }
    );
    assert!(matches!(
        late_return(&mut s, Engine::Old, "ret:2", 19),
        Admission::Journaled {
            owner: Some(Engine::New),
            ..
        }
    ));
    // Still in handover until release: nobody takes.
    assert!(claimed_dedups(&mut s, Engine::New, 20).is_empty());
    s.release(&h.id, 21).unwrap();
    assert!(claimed_dedups(&mut s, Engine::Old, 22).is_empty());
    assert_eq!(
        claimed_dedups(&mut s, Engine::New, 22),
        vec!["tg:10", "ret:1", "tg:11", "ret:2"]
    );
    // The old engine's entry points keep journaling for the new owner.
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:12", 23),
        Admission::Journaled {
            owner: Some(Engine::New),
            handover: false,
            ..
        }
    ));
    assert_eq!(claimed_dedups(&mut s, Engine::New, 24), vec!["tg:12"]);
    // A redelivered item is journaled once.
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:12", 25),
        Admission::Journaled {
            duplicate: true,
            ..
        }
    ));
    assert!(claimed_dedups(&mut s, Engine::New, 26).is_empty());
    let events: Vec<String> = s
        .history(&key())
        .unwrap()
        .iter()
        .map(|e| e["event"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        events,
        [
            "begun",
            "at_rest",
            "writer_yielded",
            "exported",
            "positioned",
            "imported",
            "verified",
            "flipped",
            "released"
        ]
    );
}

#[test]
fn a_human_stop_at_any_step_before_the_flip_aborts_and_leaves_the_conversation_where_it_was() {
    for stop_after in 0..7 {
        let mut s = FlagStore::memory().unwrap();
        let h = s.begin(&key(), Engine::New, 1, LEASE).unwrap();
        human(&mut s, Engine::Old, "tg:during", 2);
        let steps: [&dyn Fn(&mut FlagStore); 6] = [
            &|s| {
                s.at_rest(&h.id, 3).unwrap();
            },
            &|s| {
                s.writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), 3)
                    .unwrap();
            },
            &|s| {
                s.exported(&h.id, "d", 3).unwrap();
            },
            &|s| {
                s.positioned(&h.id, 3).unwrap();
            },
            &|s| {
                s.imported(&h.id, 3).unwrap();
            },
            &|s| {
                s.verified(&h.id, true, 3).unwrap();
            },
        ];
        for step in steps.iter().take(stop_after) {
            step(&mut s);
        }
        let outcome = s.stop(&key(), 4).unwrap();
        assert!(
            matches!(outcome, StopOutcome::Aborted { .. }),
            "step {stop_after}: {outcome:?}"
        );
        assert_eq!(outcome.owner().engine, Some(Engine::Old));
        assert!(matches!(s.flip(&h.id, || 5), Err(FlagError::NoHandover(_))));
        assert_eq!(s.owner(&key()).unwrap(), Owner::DEFAULT);
        // The message sent during the aborted handover goes to the owner.
        assert_eq!(claimed_dedups(&mut s, Engine::Old, 6), vec!["tg:during"]);
        assert!(claimed_dedups(&mut s, Engine::New, 6).is_empty());
    }
}

#[test]
fn a_stop_after_the_conditional_write_belongs_to_the_new_owner() {
    let mut s = FlagStore::memory().unwrap();
    let id = prepare(&mut s, Engine::New, 1);
    s.flip(&id, || 2).unwrap();
    let outcome = s.stop(&key(), 3).unwrap();
    assert!(matches!(
        outcome,
        StopOutcome::AfterFlip {
            owner: Owner {
                engine: Some(Engine::New),
                revision: 1,
                ..
            }
        }
    ));
}

#[test]
fn without_external_writer_evidence_or_a_clean_verify_the_conversation_stays() {
    let mut s = FlagStore::memory().unwrap();
    let h = s.begin(&key(), Engine::New, 1, LEASE).unwrap();
    s.at_rest(&h.id, 2).unwrap();
    assert!(matches!(
        s.writer_yielded(&h.id, None, 3),
        Err(FlagError::WriterNotYielded(_))
    ));
    assert!(s.handover(&key()).unwrap().is_none());
    assert_eq!(s.owner(&key()).unwrap(), Owner::DEFAULT);

    let h = s.begin(&key(), Engine::New, 4, LEASE).unwrap();
    s.at_rest(&h.id, 4).unwrap();
    s.writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), 4)
        .unwrap();
    s.exported(&h.id, "d", 4).unwrap();
    s.positioned(&h.id, 4).unwrap();
    s.imported(&h.id, 4).unwrap();
    assert!(matches!(
        s.verified(&h.id, false, 5),
        Err(FlagError::VerifyNotClean(_))
    ));
    assert_eq!(s.owner(&key()).unwrap(), Owner::DEFAULT);
}

#[test]
fn steps_are_strictly_ordered() {
    let mut s = FlagStore::memory().unwrap();
    let h = s.begin(&key(), Engine::New, 1, LEASE).unwrap();
    assert!(matches!(
        s.exported(&h.id, "d", 2),
        Err(FlagError::OutOfOrder { .. })
    ));
    assert!(matches!(
        s.flip(&h.id, || 2),
        Err(FlagError::OutOfOrder { .. })
    ));
    assert!(matches!(
        s.begin(&key(), Engine::New, 2, LEASE),
        Err(FlagError::HandoverInProgress(_))
    ));
    s.abort(&h.id, "test", 3).unwrap();
    assert!(matches!(
        s.begin(&key(), Engine::Old, 4, LEASE),
        Err(FlagError::AlreadyOwned(..))
    ));
}

#[test]
fn an_expired_lease_aborts_an_orphan_handover_and_its_flip_is_refused() {
    let mut s = FlagStore::memory().unwrap();
    let h = s.begin(&key(), Engine::New, 1, 100).unwrap();
    human(&mut s, Engine::Old, "tg:1", 50);
    assert!(matches!(
        s.at_rest(&h.id, 500),
        Err(FlagError::NoHandover(_))
    ));
    assert_eq!(claimed_dedups(&mut s, Engine::Old, 501), vec!["tg:1"]);
    assert_eq!(s.owner(&key()).unwrap(), Owner::DEFAULT);
}

#[test]
fn a_stale_driver_cannot_flip_after_another_handover_began() {
    let mut s = FlagStore::memory().unwrap();
    let first = prepare(&mut s, Engine::New, 1);
    s.stop(&key(), 2).unwrap();
    let second = prepare(&mut s, Engine::New, 3);
    assert!(matches!(
        s.flip(&first, || 4),
        Err(FlagError::NoHandover(_))
    ));
    assert_eq!(s.flip(&second, || 4).unwrap().revision, 1);
}

#[test]
fn a_crash_on_each_side_of_the_flip_leaves_exactly_the_owner_the_write_names() {
    for crash_after_flip in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let id = {
            let mut s = FlagStore::open(&path).unwrap();
            let id = prepare(&mut s, Engine::New, 1);
            human(&mut s, Engine::Old, "tg:at-flip", 2);
            if crash_after_flip {
                s.flip(&id, || 2).unwrap();
            }
            id
            // The driver dies here: the store is dropped mid-handover.
        };
        let mut s = FlagStore::open(&path).unwrap();
        let recovered = s.recover(3).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].id, id);
        let owner = s.owner(&key()).unwrap();
        let (owner_engine, other) = if crash_after_flip {
            (Engine::New, Engine::Old)
        } else {
            (Engine::Old, Engine::New)
        };
        assert_eq!(owner.engine, Some(owner_engine));
        assert!(s.handover(&key()).unwrap().is_none());
        assert!(claimed_dedups(&mut s, other, 4).is_empty());
        assert_eq!(claimed_dedups(&mut s, owner_engine, 4), vec!["tg:at-flip"]);
    }
}

#[test]
fn the_way_back_carries_what_the_new_engine_accepted_and_never_hands_an_item_to_both() {
    let mut s = FlagStore::memory().unwrap();
    // Before: one item the old engine took from the journal.
    human(&mut s, Engine::New, "web:0", 1);
    assert_eq!(claimed_dedups(&mut s, Engine::Old, 1), vec!["web:0"]);
    let id = prepare(&mut s, Engine::New, 2);
    human(&mut s, Engine::Old, "tg:1", 3);
    s.flip(&id, || 3).unwrap();
    s.release(&id, 3).unwrap();
    assert_eq!(claimed_dedups(&mut s, Engine::New, 4), vec!["tg:1"]);
    human(&mut s, Engine::Old, "tg:2", 5);
    // R3: back to the old engine, with a late human message and a late return
    // at the flip, and a crash right after it.
    let back = s.begin(&key(), Engine::Old, 6, LEASE).unwrap();
    assert_eq!(back.from, Engine::New);
    s.at_rest(&back.id, 6).unwrap();
    s.writer_yielded(&back.id, Some(WriterEvidence::NotDeclared), 6)
        .unwrap();
    s.exported(&back.id, "d2", 6).unwrap();
    // The new engine had not taken tg:2 when the handover began: it is past
    // the position and only the old engine will see it.
    let p = s.positioned(&back.id, 7).unwrap();
    assert_eq!(p.position, Some(2));
    s.imported(&back.id, 7).unwrap();
    s.verified(&back.id, true, 7).unwrap();
    human(&mut s, Engine::Old, "tg:3", 8);
    late_return(&mut s, Engine::New, "ret:late", 8);
    let owner = s.flip(&back.id, || 8).unwrap();
    assert_eq!(
        owner,
        Owner {
            engine: Some(Engine::Old),
            revision: 2,
            position: 2
        }
    );
    s.recover(9).unwrap();
    assert!(claimed_dedups(&mut s, Engine::New, 10).is_empty());
    assert_eq!(
        s.claim(Engine::Old, 10, 100)
            .unwrap()
            .into_iter()
            .map(|e| e.dedup)
            .collect::<Vec<_>>(),
        vec!["tg:2", "tg:3", "ret:late"]
    );
    // Taken and not yet applied: a new item waits behind them (review r3).
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:4", 11),
        Admission::Journaled { .. }
    ));
    // A crash after the reservation and before the effect: the old engine
    // applies again exactly what it reserved and did not confirm.
    let again: Vec<String> = s
        .unapplied(Engine::Old)
        .unwrap()
        .into_iter()
        .map(|e| e.dedup)
        .collect();
    assert_eq!(again, vec!["tg:2", "tg:3", "ret:late"]);
}

#[test]
fn an_item_the_owner_took_is_its_own_when_its_entry_point_retries_it() {
    let mut s = FlagStore::memory().unwrap();
    let h = s.begin(&key(), Engine::New, 1, LEASE).unwrap();
    assert!(matches!(
        late_return(&mut s, Engine::Old, "instr:1", 2),
        Admission::Journaled { handover: true, .. }
    ));
    s.stop(&key(), 3).unwrap();
    assert!(matches!(s.flip(&h.id, || 3), Err(FlagError::NoHandover(_))));
    // The old engine takes it; its own store retries the instruction later.
    assert_eq!(claimed_dedups(&mut s, Engine::Old, 4), vec!["instr:1"]);
    assert!(matches!(
        late_return(&mut s, Engine::Old, "instr:1", 5),
        Admission::Direct {
            engine: Engine::Old,
            ..
        }
    ));
    // An item the other engine took stays journaled for good.
    let id = prepare(&mut s, Engine::New, 6);
    late_return(&mut s, Engine::Old, "instr:2", 7);
    s.flip(&id, || 7).unwrap();
    s.release(&id, 7).unwrap();
    assert_eq!(claimed_dedups(&mut s, Engine::New, 8), vec!["instr:2"]);
    let back = prepare(&mut s, Engine::Old, 9);
    s.flip(&back, || 9).unwrap();
    s.release(&back, 9).unwrap();
    assert!(matches!(
        late_return(&mut s, Engine::Old, "instr:2", 10),
        Admission::Journaled {
            duplicate: true,
            ..
        }
    ));
}

#[test]
fn assign_names_the_owner_of_a_new_conversation_only() {
    let mut s = FlagStore::memory().unwrap();
    let k = ConversationKey::new("app");
    assert_eq!(
        s.assign(&k, Engine::New, 1).unwrap().engine,
        Some(Engine::New)
    );
    assert_eq!(
        s.assign(&k, Engine::New, 2).unwrap().engine,
        Some(Engine::New)
    );
    assert!(matches!(
        s.assign(&k, Engine::Old, 3),
        Err(FlagError::Conflict(_))
    ));
    // Something journaled for it: it has history, so only a handover moves it.
    human(&mut s, Engine::New, "web:x", 4);
    assert!(matches!(
        s.assign(&key(), Engine::New, 5),
        Err(FlagError::Conflict(_))
    ));
}

#[test]
fn compaction_keeps_what_the_owner_has_not_taken() {
    let mut s = FlagStore::memory().unwrap();
    human(&mut s, Engine::New, "a", 1);
    human(&mut s, Engine::New, "b", 2);
    let taken = s.claim(Engine::Old, 3, 1).unwrap();
    // Claimed but not applied yet: kept (cross-check item 3).
    assert_eq!(s.compact(1_000, 10).unwrap(), 0);
    s.ack(Engine::Old, taken[0].seq).unwrap();
    assert_eq!(s.compact(1_000, 10).unwrap(), 1);
    assert_eq!(s.journal(&key()).unwrap().len(), 1);
    assert_eq!(Step::Flipped.previous(), Some(Step::Verified));
}

#[test]
fn a_crash_between_reservation_and_effect_loses_nothing_and_holds_the_handover() {
    let mut s = FlagStore::memory().unwrap();
    human(&mut s, Engine::New, "web:1", 1);
    late_return(&mut s, Engine::New, "ret:1", 1);
    s.admit(
        &key(),
        Engine::New,
        EntryPoint::Web,
        IngressKind::Control,
        "ctl:stop",
        &json!({"op": "stop"}),
        1,
    )
    .unwrap();
    // The old engine reserves all three and crashes before applying them.
    assert_eq!(s.claim(Engine::Old, 2, 10).unwrap().len(), 3);
    // A handover cannot pass rest while they are not applied: the position
    // would otherwise cover items the outgoing engine never applied.
    let h = s.begin(&key(), Engine::New, 3, LEASE).unwrap();
    assert!(matches!(
        s.at_rest(&h.id, 3),
        Err(FlagError::UnappliedJournal(_))
    ));
    let again: Vec<String> = s
        .unapplied(Engine::Old)
        .unwrap()
        .into_iter()
        .map(|e| e.dedup)
        .collect();
    assert_eq!(again, vec!["web:1", "ret:1", "ctl:stop"]);
    for e in s.unapplied(Engine::Old).unwrap() {
        s.ack(Engine::Old, e.seq).unwrap();
    }
    assert!(s.unapplied(Engine::Old).unwrap().is_empty());
    s.at_rest(&h.id, 4).unwrap();
}

#[test]
fn a_direct_admission_granted_before_the_handover_holds_rest_until_confirmed() {
    let mut s = FlagStore::memory().unwrap();
    // Admitted directly and not yet accepted by the engine...
    let a = s
        .admit(
            &key(),
            Engine::Old,
            EntryPoint::Telegram,
            IngressKind::Human,
            "tg:1",
            &json!({}),
            1,
        )
        .unwrap();
    let Admission::Direct { id: admission, .. } = a else {
        panic!("{a:?}")
    };
    // ...when the handover begins: from now on everything is journaled.
    let h = s.begin(&key(), Engine::New, 2, LEASE).unwrap();
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:2", 3),
        Admission::Journaled { .. }
    ));
    assert!(matches!(
        s.at_rest(&h.id, 3),
        Err(FlagError::AdmissionsPending(_))
    ));
    s.release_direct(admission).unwrap();
    s.at_rest(&h.id, 4).unwrap();
    s.abort(&h.id, "test", 5).unwrap();
}

/// Review r2 point 1: two admissions open; the second ends first; the
/// first runs on far past any lease. Rest stays refused until exactly the
/// first is released (or its engine restarts).
#[test]
fn rest_waits_for_each_admission_by_id_with_no_time_limit() {
    let mut s = FlagStore::memory().unwrap();
    let admit = |s: &mut FlagStore, dedup: &str, at: u64| match s
        .admit(
            &key(),
            Engine::Old,
            EntryPoint::Telegram,
            IngressKind::Human,
            dedup,
            &json!({}),
            at,
        )
        .unwrap()
    {
        Admission::Direct { id: admission, .. } => admission,
        other @ Admission::Journaled { .. } => panic!("{other:?}"),
    };
    let first = admit(&mut s, "tg:1", 1);
    let second = admit(&mut s, "tg:2", 2);
    assert_ne!(first, second);
    let h = s.begin(&key(), Engine::New, 3, 3_600_000).unwrap();
    s.release_direct(second).unwrap();
    // The first handler is slow: an hour later it may still write.
    assert!(matches!(
        s.at_rest(&h.id, 3_000_000),
        Err(FlagError::AdmissionsPending(_))
    ));
    // Releasing the second again does not release the first.
    s.release_direct(second).unwrap();
    assert!(matches!(
        s.at_rest(&h.id, 3_000_001),
        Err(FlagError::AdmissionsPending(_))
    ));
    s.release_direct(first).unwrap();
    s.at_rest(&h.id, 3_000_002).unwrap();
    s.abort(&h.id, "test", 3_000_003).unwrap();
    // An engine whose process restarted lost every handler it had: its
    // admissions are released when it starts again.
    claimed_dedups(&mut s, Engine::Old, 3_000_004);
    let _ = admit(&mut s, "tg:3", 3_000_005);
    let h = s.begin(&key(), Engine::New, 3_000_006, 3_600_000).unwrap();
    assert!(s.at_rest(&h.id, 3_000_007).is_err());
    assert_eq!(s.release_engine_admissions(Engine::Old).unwrap(), 1);
    s.at_rest(&h.id, 3_000_008).unwrap();
}

/// Review r3 point 3: a stop received by the owner aborts a handover and is
/// admitted in the same transaction; a new handover cannot reach rest until
/// the stop's application is released. Received by the other engine, it is
/// journaled for the owner.
#[test]
fn a_local_stop_holds_rest_until_it_is_applied() {
    let mut s = FlagStore::memory().unwrap();
    let h = s.begin(&key(), Engine::New, 1, LEASE).unwrap();
    let (outcome, admission) = s
        .stop_admit(
            &key(),
            Engine::Old,
            EntryPoint::Telegram,
            "tg:stop",
            &json!({}),
            2,
        )
        .unwrap();
    assert!(
        matches!(outcome, daimon_engine_flag::StopOutcome::Aborted { .. }),
        "{outcome:?}"
    );
    let Admission::Direct { id, .. } = admission else {
        panic!("{admission:?}")
    };
    assert!(s.handover(&key()).unwrap().is_none(), "{}", h.id);
    // A new handover begins while the stop is still being applied.
    let h = s.begin(&key(), Engine::New, 3, LEASE).unwrap();
    assert!(matches!(
        s.at_rest(&h.id, 4),
        Err(FlagError::AdmissionsPending(_))
    ));
    s.release_direct(id).unwrap();
    s.at_rest(&h.id, 5).unwrap();
    // The other engine receiving a stop journals it for the owner.
    s.abort(&h.id, "test", 6).unwrap();
    claimed_dedups(&mut s, Engine::Old, 6);
    let (_, admission) = s
        .stop_admit(
            &key(),
            Engine::New,
            EntryPoint::Web,
            "web:stop",
            &json!({}),
            7,
        )
        .unwrap();
    assert!(
        matches!(admission, Admission::Journaled { .. }),
        "{admission:?}"
    );
}

/// Review r3 point 4: nothing is admitted directly while an earlier item of
/// the conversation is taken and not yet applied (it would overtake it).
#[test]
fn a_direct_item_never_overtakes_an_unapplied_one() {
    let mut s = FlagStore::memory().unwrap();
    let h = s.begin(&key(), Engine::New, 1, LEASE).unwrap();
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:1", 2),
        Admission::Journaled { .. }
    ));
    s.abort(&h.id, "test", 3).unwrap();
    let taken = s.claim(Engine::Old, 4, 10).unwrap();
    assert_eq!(taken.len(), 1);
    // Taken, not applied: the next item waits behind it in the journal.
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:2", 5),
        Admission::Journaled { .. }
    ));
    assert!(s.try_direct(&key(), Engine::Old, 5).unwrap().is_none());
    let taken = s.unapplied(Engine::Old).unwrap();
    s.ack(Engine::Old, taken[0].seq).unwrap();
    assert_eq!(claimed_dedups(&mut s, Engine::Old, 6), vec!["tg:2"]);
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:3", 7),
        Admission::Direct { .. }
    ));
}

/// Review r4 point 2: a transport redelivery of an item that waits in the
/// journal (taken, not applied) keeps its place; once applied, its own
/// engine's entry point may accept the redelivery (its effect key decides).
#[test]
fn a_redelivered_item_keeps_its_journal_position_until_applied() {
    let mut s = FlagStore::memory().unwrap();
    let h = s.begin(&key(), Engine::New, 1, LEASE).unwrap();
    assert!(matches!(
        human(&mut s, Engine::Old, "web:goal-a", 2),
        Admission::Journaled { .. }
    ));
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:2", 3),
        Admission::Journaled { .. }
    ));
    s.abort(&h.id, "test", 4).unwrap();
    let taken = s.claim(Engine::Old, 5, 10).unwrap();
    assert_eq!(taken.len(), 2);
    // Goal A is still pending: Telegram delivers update 2 again.
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:2", 6),
        Admission::Journaled {
            duplicate: true,
            ..
        }
    ));
    s.ack(Engine::Old, taken[0].seq).unwrap();
    s.ack(Engine::Old, taken[1].seq).unwrap();
    assert!(matches!(
        human(&mut s, Engine::Old, "tg:2", 7),
        Admission::Direct { .. }
    ));
}
