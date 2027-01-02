//! Arbitrary interleavings of what comes at the entry's door and at the
//! Gateway, claims and crashes (§7.5). Invariants, at every instant:
//!
//! - an engine takes an item only while it owns the conversation;
//! - every journaled item is taken by at most one engine, once, and applied in
//!   its order, also by the one that starts again after a crash;
//! - nothing is lost: once the owner takes, every journaled item was taken.

use std::collections::BTreeSet;

use daimon_engine_flag::{Admission, ConversationKey, Engine, EntryPoint, FlagStore, IngressKind};
use proptest::prelude::*;
use serde_json::json;

#[derive(Debug, Clone)]
enum Op {
    Ingress { by_new: bool, ret: bool },
    Claim { by_new: bool, crash: bool },
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => (any::<bool>(), any::<bool>()).prop_map(|(by_new, ret)| Op::Ingress { by_new, ret }),
        3 => (any::<bool>(), any::<bool>()).prop_map(|(by_new, crash)| Op::Claim { by_new, crash }),
    ]
}

fn engine(by_new: bool) -> Engine {
    if by_new { Engine::New } else { Engine::Gateway }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]
    #[test]
    fn journal_invariants(ops in proptest::collection::vec(op(), 1..80)) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let mut s = FlagStore::open(&path).unwrap();
        let key = ConversationKey::topic(-1, 1);
        s.assign(&key, Engine::New, 1).unwrap();
        let (mut now, mut n) = (1u64, 0u32);
        let (mut journaled, mut direct) = (Vec::<String>::new(), BTreeSet::<String>::new());
        let mut applied = Vec::<String>::new();
        for op in ops {
            now += 1;
            match op {
                Op::Ingress { by_new, ret } => {
                    n += 1;
                    let dedup = format!("i{n}");
                    let kind = if ret { IngressKind::Return } else { IngressKind::Human };
                    match s.admit(&key, engine(by_new), EntryPoint::Telegram, kind, &dedup, &json!({}), now).unwrap() {
                        Admission::Direct { engine, id } => {
                            prop_assert_eq!(engine, Engine::New);
                            prop_assert_eq!(&journaled, &applied, "it overtook an earlier one");
                            direct.insert(dedup);
                            s.release_direct(id).unwrap();
                        }
                        Admission::Journaled { .. } => journaled.push(dedup),
                    }
                }
                Op::Claim { by_new, crash } => {
                    let e = engine(by_new);
                    let found = s.claim(e, now, 3).unwrap();
                    prop_assert!(by_new || found.is_empty(), "taken by a non-owner");
                    if crash {
                        drop(s);
                        s = FlagStore::open(&path).unwrap();
                        continue;
                    }
                    for item in s.unapplied(e).unwrap() {
                        s.ack(e, item.seq).unwrap();
                        applied.push(item.dedup);
                    }
                }
            }
        }
        s.claim(Engine::New, now + 1, 10_000).unwrap();
        for item in s.unapplied(Engine::New).unwrap() {
            s.ack(Engine::New, item.seq).unwrap();
            applied.push(item.dedup);
        }
        prop_assert_eq!(&journaled, &applied);
        prop_assert!(journaled.iter().all(|d| !direct.contains(d)));
    }
}
