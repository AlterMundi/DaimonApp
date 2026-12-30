//! Arbitrary interleavings of ingress on both engines, claims, handover
//! steps in both directions, human stops, lease expiry and driver crashes
//! (§7.5). Invariants, at every instant:
//!
//! - one owner, changed only by a committed flip (never by a stop or crash);
//! - an engine takes an item only while it owns the conversation and no
//!   handover is in progress (one writer at every instant);
//! - every journaled item is taken by at most one engine, once;
//! - nothing is lost: once no handover is in progress and the owner takes,
//!   every journaled item has been taken.

use std::collections::{BTreeMap, BTreeSet};

use daimon_engine_flag::{
    Admission, ConversationKey, Engine, EntryPoint, FlagStore, IngressKind, Step, WriterEvidence,
};
use proptest::prelude::*;
use serde_json::json;

#[derive(Debug, Clone)]
enum Op {
    Ingress { by_new: bool, ret: bool },
    Claim { by_new: bool },
    Begin,
    Advance,
    Flip,
    Release,
    Stop,
    DriverCrash,
    Wait(u64),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => (any::<bool>(), any::<bool>()).prop_map(|(by_new, ret)| Op::Ingress { by_new, ret }),
        3 => any::<bool>().prop_map(|by_new| Op::Claim { by_new }),
        2 => Just(Op::Begin),
        5 => Just(Op::Advance),
        2 => Just(Op::Flip),
        2 => Just(Op::Release),
        1 => Just(Op::Stop),
        1 => Just(Op::DriverCrash),
        1 => (0u64..400).prop_map(Op::Wait),
    ]
}

fn engine(by_new: bool) -> Engine {
    if by_new { Engine::New } else { Engine::Old }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]
    #[test]
    fn handover_invariants(ops in proptest::collection::vec(op(), 1..80)) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let mut s = FlagStore::open(&path).unwrap();
        let key = ConversationKey::topic(-1, 1);
        let mut now = 1u64;
        let mut n = 0u32;
        let mut journaled: BTreeSet<String> = BTreeSet::new();
        let mut direct: Vec<(String, Engine)> = Vec::new();
        let mut taken: BTreeMap<String, Engine> = BTreeMap::new();
        let mut handover: Option<String> = None;
        let mut owner = s.owner(&key).unwrap();
        for op in ops {
            now += 1;
            match op {
                Op::Ingress { by_new, ret } => {
                    n += 1;
                    let dedup = format!("i{n}");
                    let kind = if ret { IngressKind::Return } else { IngressKind::Human };
                    s.expire(now).unwrap();
                    let before = s.owner(&key).unwrap();
                    let in_handover = s.handover(&key).unwrap().is_some();
                    match s.admit(&key, engine(by_new), EntryPoint::Telegram, kind, &dedup, &json!({}), now).unwrap() {
                        Admission::Direct { engine: e, id: admission } => {
                            prop_assert_eq!(Some(e), before.engine);
                            prop_assert!(!in_handover);
                            direct.push((dedup, e));
                            s.release_direct(admission).unwrap();
                        }
                        Admission::Journaled { .. } => { journaled.insert(dedup); }
                    }
                }
                Op::Claim { by_new } => {
                    let e = engine(by_new);
                    s.expire(now).unwrap();
                    let current = s.owner(&key).unwrap();
                    let in_handover = s.handover(&key).unwrap().is_some();
                    for item in s.claim(e, now, 3).unwrap() {
                        prop_assert_eq!(current.engine, Some(e), "taken by a non-owner");
                        prop_assert!(!in_handover, "taken during a handover");
                        prop_assert!(taken.insert(item.dedup.clone(), e).is_none(), "taken twice");
                        s.ack(e, item.seq).unwrap();
                    }
                }
                Op::Begin => {
                    let to = s.owner(&key).unwrap().engine.unwrap().other();
                    if let Ok(h) = s.begin(&key, to, now, 300) { handover = Some(h.id); }
                }
                Op::Advance => {
                    if let Some(id) = &handover {
                        if let Some(h) = s.handover(&key).unwrap().filter(|h| &h.id == id) {
                            let _ = match h.step {
                                Step::Begun => s.at_rest(id, now),
                                Step::AtRest => s.writer_yielded(id, Some(WriterEvidence::NotDeclared), now),
                                Step::WriterYielded => s.exported(id, "d", now),
                                Step::Exported => s.positioned(id, now),
                                Step::Positioned => s.imported(id, now),
                                Step::Imported => s.verified(id, true, now),
                                Step::Verified | Step::Flipped => Ok(h),
                            };
                        }
                    }
                }
                Op::Flip => { if let Some(id) = &handover { let _ = s.flip(id, || now); } }
                Op::Release => { if let Some(id) = &handover { let _ = s.release(id, now); } }
                Op::Stop => { s.stop(&key, now).unwrap(); }
                Op::DriverCrash => {
                    drop(s);
                    s = FlagStore::open(&path).unwrap();
                    s.recover(now).unwrap();
                    handover = None;
                }
                Op::Wait(ms) => { now += ms; s.expire(now).unwrap(); }
            }
            // One owner; it changes only through a flip recorded in history.
            let current = s.owner(&key).unwrap();
            if current != owner {
                prop_assert_eq!(current.revision, owner.revision + 1);
                prop_assert_eq!(current.engine, owner.engine.map(Engine::other));
                let flips = s.history(&key).unwrap().iter().filter(|e| e["event"] == "flipped").count();
                prop_assert_eq!(flips as u64, current.revision);
                owner = current;
            }
        }
        // Liveness: end any handover, let the owner take.
        s.recover(now + 1).unwrap();
        let final_owner = s.owner(&key).unwrap().engine.unwrap();
        for item in s.claim(final_owner, now + 2, 10_000).unwrap() {
            prop_assert!(taken.insert(item.dedup.clone(), final_owner).is_none(), "taken twice");
        }
        for d in &journaled {
            prop_assert!(taken.contains_key(d), "journaled item {} lost", d);
        }
        for (d, _) in &direct {
            prop_assert!(!journaled.contains(d));
        }
    }
}
