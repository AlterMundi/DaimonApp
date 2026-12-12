//! The cross-session obligation ledger (review r8, part B) as a state
//! machine: whatever the order of emissions, deliveries, duplicate
//! deliveries, crashes between a receiver's effect and its acknowledgement,
//! handovers of the requesting conversation and stops, every emitted event
//! ends with one receipt, written by the requester's owner of the moment and
//! never changed; the requester's effect exists once per event; a completed
//! event returns its obligation; the same id never names two contents.

use std::collections::{BTreeMap, BTreeSet};

use daimon_engine_flag::{
    ConversationKey, Engine, EventKind, FlagError, FlagStore, Obligation, WriterEvidence,
};
use proptest::prelude::*;
use serde_json::json;

const LEASE: u64 = 60_000;

fn alpha() -> ConversationKey {
    ConversationKey::topic(100, 7)
}

fn obligation() -> Obligation {
    Obligation {
        id: "req-1".into(),
        requester: alpha(),
        executor: ConversationKey::topic(100, 8),
        instruction: "in-1".into(),
        author: json!({"kind": "session_request", "session": {"chat_id": 100, "thread_id": 7}}),
        state: "open".into(),
    }
}

/// Moves the requester to the other engine (R2/R3 on the flag).
fn move_requester(s: &mut FlagStore, now: u64) -> Result<(), FlagError> {
    let to = match s.owner(&alpha())?.engine {
        Engine::Old => Engine::New,
        Engine::New => Engine::Old,
    };
    let h = s.begin(&alpha(), to, now, LEASE)?;
    s.at_rest(&h.id, now)?;
    s.writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), now)?;
    s.exported(&h.id, "sha256:x", now)?;
    s.positioned(&h.id, now)?;
    s.imported(&h.id, now)?;
    s.verified(&h.id, true, now)?;
    s.flip(&h.id, now)?;
    s.release(&h.id, now)?;
    Ok(())
}

#[derive(Debug, Clone)]
enum Op {
    Emit(u8),
    Deliver(bool),
    CrashBeforeAck,
    MoveRequester,
    BeginAndStop,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0u8..4).prop_map(Op::Emit),
        any::<bool>().prop_map(Op::Deliver),
        Just(Op::CrashBeforeAck),
        Just(Op::MoveRequester),
        Just(Op::BeginAndStop),
    ]
}

/// The events Beta may emit: two progress reports, a final without a
/// declaration, a declared completion.
fn event(n: u8) -> (String, EventKind) {
    match n {
        0 => ("req-1:progress:1".into(), EventKind::Progress),
        1 => ("req-1:progress:2".into(), EventKind::Progress),
        2 => ("req-1:final:o-1".into(), EventKind::FinalUnconfirmed),
        _ => ("req-1:completed:o-2".into(), EventKind::Completed),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]
    #[test]
    fn every_event_is_received_once_by_the_requesters_owner_of_the_moment(ops in prop::collection::vec(op(), 1..40)) {
        let mut s = FlagStore::memory().unwrap();
        s.register_obligation(&obligation(), 1).unwrap();
        // The requester's effects travel with the conversation (its copy
        // moves with R2/R3): event id -> receipt.
        let mut effects: BTreeMap<String, String> = BTreeMap::new();
        let mut receipts: BTreeMap<String, String> = BTreeMap::new();
        let mut emitted: BTreeSet<String> = BTreeSet::new();
        let mut now = 10;
        let apply = |effects: &mut BTreeMap<String, String>, id: &str| -> String {
            effects.entry(id.to_string()).or_insert_with(|| format!("receipt-of-{id}")).clone()
        };
        for op in ops {
            now += 10;
            match op {
                Op::Emit(n) => {
                    let (id, kind) = event(n);
                    let body = json!({"text": id});
                    s.emit("req-1", &id, kind, &body, Engine::New, now).unwrap();
                    // The same id with another content is refused.
                    let other = json!({"text": "other"});
                    let conflict = s.emit("req-1", &id, kind, &other, Engine::New, now).is_err();
                    prop_assert!(conflict);
                    emitted.insert(id);
                }
                Op::Deliver(duplicate) => {
                    let owner = s.owner(&alpha()).unwrap().engine;
                    let other = if owner == Engine::Old { Engine::New } else { Engine::Old };
                    prop_assert!(s.pending_events(other).unwrap().is_empty(), "only the owner sees pending events");
                    for e in s.pending_events(owner).unwrap() {
                        let r = apply(&mut effects, &e.event_id);
                        // Another engine can never deliver it.
                        prop_assert!(s.deliver(&e.event_id, other, &r, now).is_err());
                        let got = s.deliver(&e.event_id, owner, &r, now).unwrap();
                        prop_assert_eq!(&got, &r);
                        if duplicate {
                            prop_assert_eq!(s.deliver(&e.event_id, owner, "late", now).unwrap(), r.clone());
                        }
                        receipts.insert(e.event_id.clone(), r);
                    }
                }
                Op::CrashBeforeAck => {
                    let owner = s.owner(&alpha()).unwrap().engine;
                    if let Some(e) = s.pending_events(owner).unwrap().first() {
                        apply(&mut effects, &e.event_id);
                    }
                }
                Op::MoveRequester => move_requester(&mut s, now).unwrap(),
                Op::BeginAndStop => {
                    let to = if s.owner(&alpha()).unwrap().engine == Engine::Old { Engine::New } else { Engine::Old };
                    s.begin(&alpha(), to, now, LEASE).unwrap();
                    // Nobody delivers during a handover.
                    prop_assert!(s.pending_events(Engine::Old).unwrap().is_empty());
                    prop_assert!(s.pending_events(Engine::New).unwrap().is_empty());
                    s.stop(&alpha(), now).unwrap();
                }
            }
            // Receipts never change.
            for e in s.obligation_events(&alpha()).unwrap() {
                if let Some(r) = &e.receipt {
                    if let Some(seen) = receipts.get(&e.event_id) {
                        prop_assert_eq!(r, seen);
                    }
                }
            }
        }
        // Drained by whoever owns the requester: everything is received once,
        // each receipt is the requester's effect for that event.
        let owner = s.owner(&alpha()).unwrap().engine;
        for e in s.pending_events(owner).unwrap() {
            let r = apply(&mut effects, &e.event_id);
            s.deliver(&e.event_id, owner, &r, now + 1).unwrap();
        }
        let events = s.obligation_events(&alpha()).unwrap();
        prop_assert_eq!(events.len(), emitted.len());
        for e in &events {
            prop_assert_eq!(e.receipt.as_ref(), effects.get(&e.event_id));
        }
        let completed = emitted.contains("req-1:completed:o-2");
        if !events.is_empty() {
            prop_assert_eq!(events.iter().all(|e| e.obligation.state == "returned"), completed);
        }
    }
}
