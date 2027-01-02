//! The cross-session obligation ledger (review r8, part B) as a state
//! machine: whatever the order of emissions, deliveries, duplicate
//! deliveries, crashes between a receiver's effect and its acknowledgement,
//! handovers of the requesting conversation and stops, every emitted event
//! ends with one receipt, written by the requester's owner of the moment and
//! never changed; the requester's effect exists once per event; a completed
//! event returns its obligation; the same id never names two contents.
//!
//! Review r9: each engine keeps its own effects, under its own key for the
//! event (the old engine `cross:<event>`, the new core `event:<event>`),
//! and a move carries the requester's effects by the R2/R3 rule (R2: the old
//! return under `event:<event>`; R3: the old engine's receiver applied to
//! the carried event). A receipt lost after the effect, then a move, must
//! still end in one return per event: the retry finds the carried one. The
//! same cut with the real stores: `a_cross_session_return_keeps_its_event_id_both_ways`
//! (bridge, new-core store) and the r9 rows of `j_flip_old.py` (both engines).
//!
//! Review r10: a withdrawal at any point. An event the requester's owner
//! had not applied before it is suppressed with no return on either engine;
//! one it had applied keeps its receipt; a completion never returns a
//! withdrawn obligation.

use std::collections::{BTreeMap, BTreeSet};

use daimon_engine_flag::{
    ConversationKey, Engine, EventKind, FlagError, FlagStore, Obligation, Request, WriterEvidence,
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
        epoch: "e1".into(),
    }
}

/// Moves the requester to the other engine (R2/R3 on the flag).
fn move_requester(s: &mut FlagStore, now: u64) -> Result<(), FlagError> {
    let to = match s.owner(&alpha())?.engine.unwrap() {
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
    s.flip(&h.id, || now)?;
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
    Withdraw,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0u8..4).prop_map(Op::Emit),
        any::<bool>().prop_map(Op::Deliver),
        Just(Op::CrashBeforeAck),
        Just(Op::MoveRequester),
        Just(Op::BeginAndStop),
        Just(Op::Withdraw),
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
        // Each engine's store of the requester's returns, under its own key
        // for the event: key -> (return id, the event's lineage).
        let mut stores: [BTreeMap<String, (String, String)>; 2] = Default::default();
        let mut fresh: BTreeMap<String, u32> = BTreeMap::new();
        let mut receipts: BTreeMap<String, String> = BTreeMap::new();
        let mut emitted: BTreeSet<String> = BTreeSet::new();
        let mut now = 10;
        let key = |engine: Engine, id: &str| match engine {
            Engine::Old => format!("cross:{id}"),
            Engine::New => format!("event:{id}"),
        };
        let slot = |engine: Engine| usize::from(engine == Engine::New);
        // A receiver: the return it finds under its key, or a new one.
        let apply = |stores: &mut [BTreeMap<String, (String, String)>; 2],
                     fresh: &mut BTreeMap<String, u32>,
                     engine: Engine,
                     id: &str|
         -> String {
            let store = &mut stores[slot(engine)];
            if let Some((r, _)) = store.get(&key(engine, id)) {
                return r.clone();
            }
            *fresh.entry(id.to_string()).or_default() += 1;
            let r = format!("{}-{}", engine.as_str(), store.len());
            store.insert(key(engine, id), (r.clone(), id.to_string()));
            r
        };
        // The model's obligation state, and the receiver of the requester's
        // owner: the return it already holds is the receipt; otherwise a
        // withdrawn obligation is suppressed with no effect (review r10);
        // otherwise a new return.
        let mut state = "open";
        let receive = |stores: &mut [BTreeMap<String, (String, String)>; 2],
                       fresh: &mut BTreeMap<String, u32>,
                       engine: Engine,
                       id: &str,
                       withdrawn: bool|
         -> String {
            match stores[slot(engine)].get(&key(engine, id)) {
                Some((r, _)) => r.clone(),
                None if withdrawn => "suppressed:request withdrawn".into(),
                None => apply(stores, fresh, engine, id),
            }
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
                    let owner = s.owner(&alpha()).unwrap().engine.unwrap();
                    let other = if owner == Engine::Old { Engine::New } else { Engine::Old };
                    prop_assert!(s.pending_events(other).unwrap().is_empty(), "only the owner sees pending events");
                    for e in s.pending_events(owner).unwrap() {
                        let r = receive(&mut stores, &mut fresh, owner, &e.event_id, state == "withdrawn");
                        if e.kind == EventKind::Completed && state == "open" && !r.starts_with("suppressed:") {
                            state = "returned";
                        }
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
                    let owner = s.owner(&alpha()).unwrap().engine.unwrap();
                    if let Some(e) = s.pending_events(owner).unwrap().first() {
                        receive(&mut stores, &mut fresh, owner, &e.event_id, state == "withdrawn");
                    }
                }
                Op::MoveRequester => {
                    let from = s.owner(&alpha()).unwrap().engine.unwrap();
                    move_requester(&mut s, now).unwrap();
                    // The bundle carries the requester's returns by event id.
                    let carried: Vec<(String, String)> = stores[slot(from)].values().cloned().collect();
                    for (r, id) in carried {
                        let to = from.other();
                        if from == Engine::Old {
                            // R2: the old return, under the new core's key.
                            stores[slot(to)].entry(key(to, &id)).or_insert((format!("o-instr-{r}"), id));
                        } else {
                            // R3: the old engine's receiver applied to it.
                            // (A translation, not a new return.)
                            apply(&mut stores, &mut BTreeMap::new(), to, &id);
                        }
                    }
                }
                Op::Withdraw => {
                    let withdrawn = s.withdraw(&alpha(), None, now).unwrap();
                    prop_assert_eq!(withdrawn.len(), usize::from(state == "open"));
                    if state == "open" {
                        state = "withdrawn";
                    }
                }
                Op::BeginAndStop => {
                    let to = if s.owner(&alpha()).unwrap().engine == Some(Engine::Old) { Engine::New } else { Engine::Old };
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
        let owner = s.owner(&alpha()).unwrap().engine.unwrap();
        for e in s.pending_events(owner).unwrap() {
            let r = receive(&mut stores, &mut fresh, owner, &e.event_id, state == "withdrawn");
            if e.kind == EventKind::Completed && state == "open" && !r.starts_with("suppressed:") {
                state = "returned";
            }
            s.deliver(&e.event_id, owner, &r, now + 1).unwrap();
        }
        let events = s.obligation_events(&alpha()).unwrap();
        prop_assert_eq!(events.len(), emitted.len());
        // Read by its key, an obligation tells the same as the whole ledger.
        let mut said = s.said_of("req-1").unwrap();
        let mut whole: Vec<_> = events.iter().map(|e| (e.event_id.clone(), e.kind, e.emitted_by)).collect();
        said.sort_by(|a, b| a.0.cmp(&b.0));
        whole.sort_by(|a, b| a.0.cmp(&b.0));
        prop_assert_eq!(said, whole);
        prop_assert!(events.iter().all(|e| s.holds_event(&e.event_id).unwrap()));
        prop_assert!(s.said_of("req-2").unwrap().is_empty() && !s.holds_event("none").unwrap());
        // Both ends of it read it, and nobody else.
        prop_assert_eq!(&s.obligation_events(&ConversationKey::topic(100, 8)).unwrap(), &events);
        prop_assert!(s.obligation_events(&ConversationKey::topic(100, 9)).unwrap().is_empty());
        for e in &events {
            let receipt = e.receipt.clone().unwrap();
            if receipt.starts_with("suppressed:") {
                // Withdrawn first: no return exists for it on either engine.
                prop_assert!(!fresh.contains_key(&e.event_id));
                prop_assert!(!stores.iter().flat_map(|s| s.values()).any(|(_, id)| *id == e.event_id));
                continue;
            }
            // One return per event, whatever crashed and moved, and its
            // receipt is a return one engine holds for that event.
            prop_assert_eq!(fresh.get(&e.event_id), Some(&1));
            let held = stores.iter().flat_map(|s| s.values()).any(|(r, id)| *r == receipt && *id == e.event_id);
            prop_assert!(held, "receipt {} names no return of {}", receipt, e.event_id);
            // The owner now holds that event's return.
            prop_assert!(stores[slot(owner)].contains_key(&key(owner, &e.event_id)));
        }
        // The ledger's state is the model's: returned by a delivered
        // completion, withdrawn by a withdrawal that came first.
        for e in &events {
            prop_assert_eq!(e.obligation.state.as_str(), state);
        }
    }
}

/// Crosscheck item 6: a stop's intent is written first; while it is open the
/// requester's events wait (admission closed), whatever failed after it; its
/// withdrawal applies once however often it is retried; resolved, the
/// suppressed event is delivered. An R3 import's intent for one obligation
/// closes admission only while its handover runs, and is resolved by that
/// obligation's withdrawal (the old engine's reconciliation).
#[test]
fn a_withdrawal_intent_closes_admission_until_both_sides_agree() {
    use daimon_engine_flag::WithdrawalIntent;
    let mut s = FlagStore::memory().unwrap();
    s.register_obligation(&obligation(), 1).unwrap();
    s.emit(
        "req-1",
        "req-1:completed:o-1",
        EventKind::Completed,
        &json!({"text": "done"}),
        Engine::Old,
        2,
    )
    .unwrap();
    assert_eq!(s.pending_events(Engine::Old).unwrap().len(), 1);
    let stop = WithdrawalIntent {
        id: "stop:100:7:5".into(),
        requester: alpha(),
        obligation: None,
        epoch: 5,
        handover: None,
    };
    s.intend_withdrawal(&stop, 5).unwrap();
    s.intend_withdrawal(&stop, 6).unwrap();
    // The withdrawal write has not happened yet: nothing is delivered.
    assert!(s.pending_events(Engine::Old).unwrap().is_empty());
    assert_eq!(
        s.open_withdrawals(Some(&alpha())).unwrap(),
        vec![stop.clone()]
    );
    // Retried: one withdrawal.
    assert_eq!(
        s.withdraw_intended(&stop.id, 7).unwrap(),
        vec!["req-1".to_string()]
    );
    assert!(s.withdraw_intended(&stop.id, 8).unwrap().is_empty());
    assert_eq!(
        s.open_withdrawals(None).unwrap().len(),
        1,
        "a stop waits for its store"
    );
    // The owner may not change while the stop settles (retryable).
    assert!(matches!(
        s.begin(&alpha(), Engine::New, 9, LEASE),
        Err(FlagError::StopSettling(_))
    ));
    s.resolve_withdrawal(&stop.id, 9).unwrap();
    let h = s.begin(&alpha(), Engine::New, 9, LEASE).unwrap();
    s.abort(&h.id, "the test only begins it", 9).unwrap();
    assert!(s.open_withdrawals(None).unwrap().is_empty());
    let events = s.pending_events(Engine::Old).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].obligation.state, "withdrawn");
    assert_eq!(
        s.deliver(
            "req-1:completed:o-1",
            Engine::Old,
            "suppressed:request withdrawn",
            10
        )
        .unwrap(),
        "suppressed:request withdrawn"
    );
    // The same id for another requester is a visible conflict.
    let other = WithdrawalIntent {
        requester: ConversationKey::topic(100, 9),
        ..stop
    };
    assert!(s.intend_withdrawal(&other, 11).is_err());

    // R3: one obligation, under a handover.
    let mut s = FlagStore::memory().unwrap();
    s.register_obligation(&obligation(), 1).unwrap();
    s.emit(
        "req-1",
        "req-1:progress:1",
        EventKind::Progress,
        &json!({"text": "half"}),
        Engine::Old,
        2,
    )
    .unwrap();
    let h = s.begin(&alpha(), Engine::New, 3, LEASE).unwrap();
    let import = WithdrawalIntent {
        id: format!("r3:{}:req-1", h.id),
        requester: alpha(),
        obligation: Some("req-1".into()),
        epoch: 3,
        handover: Some(h.id.clone()),
    };
    s.intend_withdrawal(&import, 3).unwrap();
    s.abort(&h.id, "the import failed", 4).unwrap();
    // The handover is over: its intent no longer holds the event.
    assert_eq!(s.pending_events(Engine::Old).unwrap().len(), 1);
    let h = s.begin(&alpha(), Engine::New, 5, LEASE).unwrap();
    let again = WithdrawalIntent {
        id: format!("r3:{}:req-1", h.id),
        handover: Some(h.id.clone()),
        ..import
    };
    s.intend_withdrawal(&again, 5).unwrap();
    s.abort(&h.id, "a human stop", 6).unwrap();
    s.register_obligation(&obligation(), 6).unwrap();
    // The old engine's reconciliation withdraws it: the intent is resolved.
    assert_eq!(
        s.withdraw(&alpha(), Some("req-1"), 7).unwrap(),
        vec!["req-1".to_string()]
    );
    assert!(
        s.open_withdrawals(None)
            .unwrap()
            .iter()
            .all(|w| w.id != again.id)
    );
}

/// #1728: a consultation the new engine asks is a request keyed by its
/// requester and consultation, bound to one request. A Stop withdraws it
/// whether or not the old engine took it yet: an obligation registered for
/// it after the Stop is withdrawn from the start, one registered before is
/// withdrawn with it. A refusal stays until the requester closes it against
/// its receipt; one not read before the Stop is withdrawn.
#[test]
fn a_request_of_the_new_engine_is_ordered_against_its_stop() {
    let asked = |c: &str| Request {
        requester: alpha(),
        consultation: c.into(),
        body: json!({"selector": "Beta", "text": "?", "parent": "tg:1", "private": true}),
        reason: None,
    };
    let taken = |c: &str| Obligation {
        id: format!("req-{c}"),
        author: json!({"kind": "session_request", "consultation": c}),
        ..obligation()
    };
    let state = |s: &FlagStore, id: &str| s.obligation(id).unwrap().unwrap().state;
    let listed = |s: &FlagStore, state: &str| -> Vec<String> {
        let all = s.requests(Some(state), None).unwrap();
        all.into_iter().map(|r| r.consultation).collect()
    };
    let mut s = FlagStore::memory().unwrap();
    for c in ["c1", "c2", "c3", "c4"] {
        assert_eq!(s.request(&asked(c), 1).unwrap()[0].body, asked(c).body);
        assert_eq!(
            s.request(&asked(c), 2).unwrap()[0].body,
            asked(c).body,
            "the same again"
        );
    }
    let mut other = asked("c1");
    other.body["text"] = json!("!");
    assert_ne!(
        s.request(&other, 2).unwrap()[0].body,
        other.body,
        "another under its key"
    );
    s.register_obligation(&taken("c1"), 3).unwrap();
    assert_eq!(state(&s, "req-c1"), "open");
    assert!(
        s.settle_request(&asked("c3"), true, "no such topic")
            .unwrap()
    );
    assert!(s.settle_request(&asked("c4"), true, "itself").unwrap());
    assert!(s.settle_request(&asked("c3"), false, "o1").unwrap());
    assert_eq!(listed(&s, "pending"), ["c2"]);
    // The Stop: the taken one, the one not taken yet, the unread refusal.
    s.withdraw(&alpha(), None, 4).unwrap();
    assert!(listed(&s, "pending").is_empty() && listed(&s, "refused").is_empty());
    assert_eq!(listed(&s, "withdrawn"), ["c1", "c2", "c4"]);
    assert_eq!(state(&s, "req-c1"), "withdrawn");
    s.register_obligation(&taken("c2"), 5).unwrap();
    assert_eq!(state(&s, "req-c2"), "withdrawn", "taken after the Stop");
    assert_eq!(listed(&s, "closed"), ["c3"]);
    assert!(!s.settle_request(&asked("c3"), false, "o2").unwrap());
}

/// #1778: an entry of the new engine names its conversation; the others
/// find it by key or name (case-insensitive, with or without `#`), only
/// while the new engine owns it, and only when one matches.
#[test]
fn a_conversation_of_the_new_engine_is_found_by_its_name() {
    let mut s = FlagStore::memory().unwrap();
    let beta = ConversationKey::topic(100, 8);
    s.register_conversation(&beta, "Beta", 1).unwrap();
    assert_eq!(
        s.conversation_named("Beta").unwrap(),
        None,
        "still the old engine's"
    );
    s.assign(&beta, Engine::New, 2).unwrap();
    for selector in ["Beta", "#beta", " BETA ", "100:8"] {
        assert_eq!(
            s.conversation_named(selector).unwrap(),
            Some((beta.clone(), "Beta".into())),
            "{selector}"
        );
    }
    assert_eq!(s.conversation_named("Gamma").unwrap(), None);
    assert_eq!(s.conversation_named("#").unwrap(), None);
    // Two of the same name: the old engine resolves it.
    let other = ConversationKey::topic(100, 9);
    s.register_conversation(&other, "beta", 3).unwrap();
    s.assign(&other, Engine::New, 4).unwrap();
    assert_eq!(s.conversation_named("Beta").unwrap(), None);
    // A rename at the next start replaces the name.
    s.register_conversation(&other, "Gamma", 5).unwrap();
    assert_eq!(
        s.conversation_named("beta").unwrap().map(|(k, _)| k),
        Some(beta)
    );
}

/// #1778: a direct request is never pending for the old engine; it is
/// taken by its obligation with its content bound, once; another request
/// under its key is left alone; a Stop first leaves its obligation
/// withdrawn.
#[test]
fn a_direct_request_is_taken_by_its_obligation_at_once() {
    let mut s = FlagStore::memory().unwrap();
    let asked = |c: &str| Request {
        requester: alpha(),
        consultation: c.into(),
        body: json!({"selector": "Beta", "text": "?", "parent": null, "private": true}),
        reason: None,
    };
    let direct = |c: &str| Obligation {
        id: format!("direct:{c}"),
        instruction: format!("direct-{c}"),
        author: json!({"kind": "session_request", "consultation": c, "direct": true}),
        epoch: String::new(),
        ..obligation()
    };
    let content = json!({"text": "?", "parent": null, "report_to_topic": false});
    let held = s
        .request_direct(&asked("c1"), &direct("c1"), &content, 1)
        .unwrap();
    assert_eq!(held[0].body, asked("c1").body);
    assert!(
        s.requests(Some("pending"), None).unwrap().is_empty(),
        "never pending"
    );
    assert_eq!(s.requests(Some("taken"), None).unwrap().len(), 1);
    assert_eq!(s.obligation("direct:c1").unwrap().unwrap().state, "open");
    assert_eq!(s.bound_request("direct:c1").unwrap(), Some(content.clone()));
    // Again: the same records.
    s.request_direct(&asked("c1"), &direct("c1"), &content, 2)
        .unwrap();
    assert_eq!(s.obligations_in("open").unwrap().len(), 1);
    // Another request under the key: nothing written for it.
    let mut other = asked("c1");
    other.body["text"] = json!("!");
    let held = s
        .request_direct(&other, &direct("c1-other"), &content, 3)
        .unwrap();
    assert_ne!(held[0].body, other.body);
    assert!(s.obligation("direct:c1-other").unwrap().is_none());
    // A Stop withdraws it; one asked after a withdrawn request is withdrawn.
    s.withdraw(&alpha(), None, 4).unwrap();
    assert_eq!(
        s.obligation("direct:c1").unwrap().unwrap().state,
        "withdrawn"
    );
    s.request(&asked("c2"), 5).unwrap();
    s.withdraw(&alpha(), None, 6).unwrap();
    s.request_direct(&asked("c2"), &direct("c2"), &content, 7)
        .unwrap();
    assert!(
        s.obligation("direct:c2").unwrap().is_none(),
        "its key holds the withdrawn request"
    );
}

/// #2189: a request made on something heard is not written where an entry that
/// does not know that served the asked one last, and while it is open no
/// conversation is given to one. A request of any other kind holds nothing.
#[test]
fn a_request_made_on_something_heard_keeps_to_releases_that_know_it() {
    let number = daimon_engine_flag::READS_HEARD;
    let mut s = FlagStore::memory().unwrap();
    let on = |c: &str, heard: serde_json::Value| {
        let asked = Request {
            requester: alpha(),
            consultation: c.into(),
            body: json!({"selector": "Beta", "text": "?"}),
            reason: None,
        };
        let o = Obligation {
            id: format!("direct:{c}"),
            instruction: format!("direct-{c}"),
            author: json!({"kind": "session_request", "consultation": c, "on_heard": heard}),
            epoch: String::new(),
            ..obligation()
        };
        (asked, o)
    };
    let ask = |s: &mut FlagStore, (asked, o): (Request, Obligation)| {
        s.request_direct(&asked, &o, &json!({"text": "?"}), 1)
    };
    let kitchen = || json!({"place": "kitchen", "microphone": "table", "at": 1});
    let beta = obligation().executor;
    s.assign(&beta, Engine::New, 1).unwrap();
    // No entry served it yet: what opens it is of now.
    ask(&mut s, on("c1", kitchen())).unwrap();
    assert_eq!(s.on_heard(number - 1).unwrap()[0].id, "direct:c1");
    assert!(s.on_heard(number).unwrap().is_empty());
    let elsewhere = ConversationKey::topic(100, 77);
    for key in [&beta, &elsewhere] {
        let no = s.set_aside(key, number - 1).unwrap_err().to_string();
        assert!(no.contains("direct:c1") && no.contains("open"), "{no}");
    }
    s.withdraw(&alpha(), None, 2).unwrap();
    ask(&mut s, on("c2", json!(null))).unwrap();
    s.register_entry(&beta, "Beta", 3).unwrap();
    s.set_aside(&beta, number - 1).unwrap();
    let no = ask(&mut s, on("c3", kitchen())).unwrap_err();
    assert!(matches!(no, FlagError::NotRead(..)), "{no}");
    assert!(s.obligation("direct:c3").unwrap().is_none());
    assert!(
        s.requests(Some("taken"), None)
            .unwrap()
            .iter()
            .all(|r| r.consultation != "c3")
    );
    ask(&mut s, on("c4", json!(null))).unwrap();
    s.put_back(&beta, number).unwrap();
    ask(&mut s, on("c3", kitchen())).unwrap();
}

/// #1783 review: an explicit `CHAT:THREAD` key resolves only as a key,
/// never to another conversation whose title is that key.
#[test]
fn an_explicit_key_never_resolves_to_a_title() {
    let mut s = FlagStore::memory().unwrap();
    let old = ConversationKey::topic(100, 8);
    let new = ConversationKey::topic(100, 9);
    s.register_conversation(&new, "100:8", 1).unwrap();
    s.assign(&new, Engine::New, 2).unwrap();
    assert_eq!(
        s.conversation_named("100:8").unwrap(),
        None,
        "100:8 is the old engine's own conversation"
    );
    s.register_conversation(&old, "Old", 3).unwrap();
    s.assign(&old, Engine::New, 4).unwrap();
    assert_eq!(
        s.conversation_named("100:8").unwrap().map(|(k, _)| k),
        Some(old),
        "the key, not the title, and not ambiguous"
    );
    assert_eq!(
        s.conversation_named("100:9").unwrap().map(|(k, _)| k),
        Some(new)
    );
}

/// #1783 review, round 4: equivalent numeric keys name the same
/// conversation. The catalog compares the canonical form the key parser
/// reads (`canonical_key`), never the selector's text.
#[test]
fn equivalent_numeric_keys_name_the_same_conversation() {
    let mut s = FlagStore::memory().unwrap();
    let beta = ConversationKey::topic(100, 7);
    let gamma = ConversationKey::topic(-200, 7);
    for (n, key) in [&beta, &gamma].into_iter().enumerate() {
        let n = u64::try_from(n).unwrap();
        s.register_conversation(key, "Beta", 1 + 2 * n).unwrap();
        s.assign(key, Engine::New, 2 + 2 * n).unwrap();
    }
    for selector in ["100:7", "100:007", "+100:7", "#100:07", " 0100:+7 "] {
        assert_eq!(
            s.conversation_named(selector).unwrap().map(|(k, _)| k),
            Some(beta.clone()),
            "{selector}"
        );
        assert_eq!(
            daimon_engine_flag::canonical_key(selector).as_deref(),
            Some("100:7")
        );
    }
    for selector in ["-200:7", "-0200:007"] {
        assert_eq!(
            s.conversation_named(selector).unwrap().map(|(k, _)| k),
            Some(gamma.clone()),
            "{selector}"
        );
    }
    assert_eq!(daimon_engine_flag::canonical_key("Beta"), None);
}

/// #1783 review: the request, its obligation and its content are written
/// in one transaction: when the obligation cannot be recorded, nothing is,
/// and no request is left taken with no executor.
#[test]
fn a_direct_request_is_written_whole_or_not_at_all() {
    let mut s = FlagStore::memory().unwrap();
    let asked = Request {
        requester: alpha(),
        consultation: "c1".into(),
        body: json!({"selector": "Beta", "text": "?", "parent": null, "private": true}),
        reason: None,
    };
    let direct = Obligation {
        id: "direct:c1".into(),
        instruction: "direct-c1".into(),
        author: json!({"kind": "session_request", "consultation": "c1", "direct": true}),
        epoch: String::new(),
        ..obligation()
    };
    let content = json!({"text": "?", "parent": null, "report_to_topic": false});
    // Its id already names another executor: the obligation is refused.
    let mut other = direct.clone();
    other.executor = ConversationKey::topic(100, 99);
    other.author = json!({"kind": "session_request", "consultation": "zz"});
    s.register_obligation(&other, 1).unwrap();
    assert!(s.request_direct(&asked, &direct, &content, 2).is_err());
    assert_eq!(
        s.requests(None, Some((&alpha(), "c1"))).unwrap(),
        Vec::<Request>::new(),
        "no request left taken without its obligation"
    );
    // Its content conflicts: nothing either.
    let mut s = FlagStore::memory().unwrap();
    s.register_obligation(&direct, 1).unwrap();
    s.bind_request(&direct.id, &json!({"text": "other"}))
        .unwrap();
    assert!(s.request_direct(&asked, &direct, &content, 2).is_err());
    assert_eq!(
        s.requests(None, Some((&alpha(), "c1"))).unwrap(),
        Vec::<Request>::new()
    );
}
