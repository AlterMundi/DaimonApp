//! Items only the new engine reads (#1826, #1785; `SabioAstra` r3 on #1851):
//! a human message routed to a conversation of the new core, in the core's
//! format or either format of the old Gateway. A conversation moves to the
//! old engine only once they are applied, and compaction keeps each one as
//! a bounded receipt its producer settles by.

use daimon_engine_flag::{
    ConversationKey, DirectRoute, Engine, EntryPoint, FlagError, FlagStore, IngressKind,
    Obligation, OwnedAdmission, Request,
};
use serde_json::{Value, json};

fn beta() -> ConversationKey {
    ConversationKey::topic(100, 8)
}

/// The old Gateway's item for a human's app message routed to a topic of the
/// new core (`routing::dispatch`, #1785): a UUID instruction, the author,
/// the words and the app return; no `route` object.
fn gateway_app() -> Value {
    json!({"instruction": "3f2a9c4e-uuid", "dedup": "instruction:3f2a9c4e-uuid", "text": "dale",
           "author": 100, "return": {"surface": "web", "conversation": "100:7", "message": "in-5"}})
}

/// The old Gateway's item for a human's Telegram message its general routed
/// (`new_core::telegram_route`, #1826): a UUID instruction and a `route`.
fn gateway_telegram() -> Value {
    json!({"instruction": "7b1d-uuid", "dedup": "instruction:7b1d-uuid", "text": "abrí la sala",
           "author": 100, "route": {"from": "100:7", "surface": "telegram",
           "origin": {"surface": "telegram", "conversation": "100:7", "message": "55"}}})
}

fn store() -> FlagStore {
    let mut s = FlagStore::memory().unwrap();
    s.assign(&beta(), Engine::New, 1).unwrap();
    s
}

fn admit(s: &mut FlagStore, payload: &Value, now: u64) -> OwnedAdmission {
    let dedup = payload["dedup"].as_str().unwrap().to_string();
    s.admit_owned(
        &beta(),
        Engine::New,
        EntryPoint::SessionRequest,
        IngressKind::Return,
        &dedup,
        payload,
        now,
    )
    .unwrap()
}

fn apply_all(s: &mut FlagStore) {
    for e in s.claim(Engine::New, 3, 100).unwrap() {
        s.ack(Engine::New, e.seq).unwrap();
    }
}

#[test]
fn an_unapplied_gateway_app_message_holds_the_move_to_the_old_engine() {
    let mut s = store();
    admit(&mut s, &gateway_app(), 2);
    assert!(matches!(
        s.begin(&beta(), Engine::Old, 3, 1_000),
        Err(FlagError::RoutesPending(_, 1))
    ));
    apply_all(&mut s);
    assert!(s.begin(&beta(), Engine::Old, 4, 1_000).is_ok());
}

#[test]
fn compaction_keeps_a_receipt_of_each_gateway_route() {
    for payload in [gateway_app(), gateway_telegram()] {
        let mut s = store();
        admit(&mut s, &payload, 2);
        apply_all(&mut s);
        s.compact(u64::MAX / 2, 0).unwrap();
        let kept = s.journal(&beta()).unwrap();
        assert_eq!(kept.len(), 1, "{payload}");
        // Its words go; its key stays: the producer's settlement finds it.
        assert!(!kept[0].payload.to_string().contains("dale"));
        assert!(!kept[0].payload.to_string().contains("abrí"));
        assert!(matches!(
            admit(&mut s, &payload, 5),
            OwnedAdmission::Journaled {
                duplicate: true,
                ..
            }
        ));
        // A second compaction keeps the receipt.
        s.compact(u64::MAX / 2, 0).unwrap();
        assert_eq!(s.journal(&beta()).unwrap().len(), 1);
    }
}

#[test]
fn compaction_still_deletes_what_the_old_engine_could_read() {
    let mut s = store();
    s.admit(
        &beta(),
        Engine::Old,
        EntryPoint::Telegram,
        IngressKind::Human,
        "tg:1",
        &json!({"update_id": 1}),
        2,
    )
    .unwrap();
    apply_all(&mut s);
    assert_eq!(s.compact(u64::MAX / 2, 0).unwrap(), 1);
    assert!(s.journal(&beta()).unwrap().is_empty());
}

/// `SabioAstra` r4 (#1851): a request carrying a routed message is written
/// as a direct obligation only while the new engine owns its executor with
/// no handover in progress, checked in the same transaction.
#[test]
fn a_routed_direct_request_waits_unless_the_new_engine_owns_its_executor() {
    let request = Request {
        requester: ConversationKey::topic(100, 7),
        consultation: "c-1".into(),
        body: json!({"selector": "t8", "text": "x", "parent": "tg:12", "private": false,
                     "route": {"chat": 100, "target": "100:8", "id": "r1",
                               "original": "tg:12"}}),
        reason: None,
    };
    let obligation = Obligation {
        id: "req-1".into(),
        requester: ConversationKey::topic(100, 7),
        executor: beta(),
        instruction: "in-1".into(),
        author: json!({"kind": "session_request"}),
        state: "open".into(),
        epoch: "e1".into(),
    };
    let content = json!({"text": "x"});
    // Moving: nothing written.
    let mut s = store();
    let h = s.begin(&beta(), Engine::Old, 2, 1_000).unwrap();
    assert_eq!(
        s.request_direct_owned(&request, &obligation, &content, 3)
            .unwrap(),
        DirectRoute::Waits
    );
    assert!(s.requests(None, None).unwrap().is_empty());
    s.abort(&h.id, "test", 4).unwrap();
    // Owned by the new engine, no handover: written once.
    let held = s
        .request_direct_owned(&request, &obligation, &content, 5)
        .unwrap();
    assert!(matches!(held, DirectRoute::Held(h) if h.len() == 1));
    assert_eq!(s.obligations_in("open").unwrap().len(), 1);
    // The old engine owns it: nothing written.
    let mut old = FlagStore::memory().unwrap();
    old.assign(&beta(), Engine::Old, 1).unwrap();
    assert_eq!(
        old.request_direct_owned(&request, &obligation, &content, 2)
            .unwrap(),
        DirectRoute::Waits
    );
    assert!(old.obligations_in("open").unwrap().is_empty());
}

fn routed(consultation: &str, mut route: Value, parent: &str) -> Request {
    if route.get("id").is_some() {
        route["original"] = json!(parent);
    }
    Request {
        requester: ConversationKey::topic(100, 7),
        consultation: consultation.into(),
        body: json!({"selector": "t8", "text": "x", "parent": parent, "private": false,
                     "route": route}),
        reason: None,
    }
}

fn obligation_to(id: &str, executor: ConversationKey) -> Obligation {
    Obligation {
        id: id.into(),
        requester: ConversationKey::topic(100, 7),
        executor,
        instruction: format!("in-{id}"),
        author: json!({"kind": "session_request"}),
        state: "open".into(),
        epoch: "e1".into(),
    }
}

/// `SabioAstra` r5 #1 (#1851): the store takes a routed request directly
/// only when its executor is the conversation the route is pinned to, in
/// the requester's chat. A route with no pin (a title only the Gateway may
/// resolve), pinned elsewhere, or naming another chat is refused and
/// nothing is written, whoever owns the executor.
#[test]
fn a_routed_direct_request_is_taken_only_at_its_pin_in_its_chat() {
    let mut s = store();
    let elsewhere = ConversationKey::topic(-5, 3);
    s.assign(&elsewhere, Engine::New, 1).unwrap();
    let content = json!({"text": "x"});
    for (n, (route, executor)) in [
        // Her shape: an unknown title, then a New owner in another chat.
        (
            json!({"chat": 100, "target": null, "id": "r1"}),
            elsewhere.clone(),
        ),
        // No pin, same chat.
        (json!({"chat": 100, "target": null, "id": "r1"}), beta()),
        // Pinned to another conversation.
        (json!({"chat": 100, "target": "100:9", "id": "r1"}), beta()),
        // Pinned in another chat, executor there too.
        (
            json!({"chat": -5, "target": "-5:3", "id": "r1"}),
            elsewhere.clone(),
        ),
        // The chat in the scope is not the executor's.
        (json!({"chat": -5, "target": "100:8", "id": "r1"}), beta()),
        // No route identity (no id, so no original either).
        (json!({"chat": 100, "target": "100:8"}), beta()),
    ]
    .into_iter()
    .enumerate()
    {
        let request = routed(&format!("c-{n}"), route.clone(), "tg:12");
        let o = obligation_to(&format!("req-{n}"), executor);
        let out = s.request_direct_owned(&request, &o, &content, 3).unwrap();
        assert!(matches!(out, DirectRoute::Refused(_)), "{route}: {out:?}");
    }
    assert!(s.requests(None, None).unwrap().is_empty());
    assert!(s.obligations_in("open").unwrap().is_empty());
    // Pinned here, in this chat: taken.
    let request = routed(
        "c-ok",
        json!({"chat": 100, "target": "100:008", "id": "r1"}),
        "tg:12",
    );
    let out = s
        .request_direct_owned(&request, &obligation_to("req-ok", beta()), &content, 4)
        .unwrap();
    assert!(
        matches!(out, DirectRoute::Held(ref h) if h.len() == 1),
        "{out:?}"
    );
}

/// `SabioAstra` r5 #2 (#1851): one route per human original and
/// destination across both paths. The old Gateway's claim of a topic it
/// selected for one route refuses a second route of the same original
/// taken directly there (after the topic moved to the new engine), and the
/// reverse; the same route claims again freely, another original or
/// another destination is free, and a refused request frees its claims.
#[test]
fn one_claim_per_original_and_destination_on_either_path() {
    let mut s = store();
    let requester = "100:7";
    assert_eq!(
        s.claim_route(requester, "tg:12", "100:8", "rA", 1).unwrap(),
        None
    );
    assert_eq!(
        s.claim_route(requester, "tg:12", "100:008", "rA", 2)
            .unwrap(),
        None
    );
    assert_eq!(
        s.claim_route(requester, "tg:12", "100:8", "rB", 3).unwrap(),
        Some("rA".into())
    );
    assert_eq!(
        s.claim_route(requester, "tg:12", "100:9", "rB", 3).unwrap(),
        None
    );
    assert_eq!(
        s.claim_route(requester, "tg:13", "100:8", "rB", 3).unwrap(),
        None
    );
    // Taken directly by another route of the same original: refused.
    let content = json!({"text": "x"});
    let request = routed(
        "c-b",
        json!({"chat": 100, "target": "100:8", "id": "rB"}),
        "tg:12",
    );
    let out = s
        .request_direct_owned(&request, &obligation_to("req-b", beta()), &content, 4)
        .unwrap();
    assert!(
        matches!(&out, DirectRoute::Refused(why) if why.contains("route rA")),
        "{out:?}"
    );
    assert!(s.obligations_in("open").unwrap().is_empty());
    // The holder's own direct request goes through.
    let request = routed(
        "c-a",
        json!({"chat": 100, "target": "100:8", "id": "rA"}),
        "tg:12",
    );
    let out = s
        .request_direct_owned(&request, &obligation_to("req-a", beta()), &content, 5)
        .unwrap();
    assert!(matches!(out, DirectRoute::Held(_)), "{out:?}");
    // A refused request of another route releases nothing of rB's; rB's
    // request refused (by the old Gateway, at any step) releases its claims:
    // the topic is free again for that original.
    let pending = |id: &str, holder: &str| {
        routed(
            id,
            json!({"chat": 100, "target": null, "id": holder}),
            "tg:12",
        )
    };
    for (id, holder) in [("c-x", "rX"), ("c-b2", "rB")] {
        s.request(&pending(id, holder), 6).unwrap();
    }
    assert!(s.settle_request(&pending("c-x", "rX"), true, "no").unwrap());
    assert_eq!(
        s.claim_route(requester, "tg:12", "100:9", "rC", 7).unwrap(),
        Some("rB".into())
    );
    assert!(
        s.settle_request(&pending("c-b2", "rB"), true, "no")
            .unwrap()
    );
    assert_eq!(
        s.claim_route(requester, "tg:12", "100:9", "rC", 8).unwrap(),
        None
    );
    // rA's claim, whose request was taken, stays.
    assert_eq!(
        s.claim_route(requester, "tg:12", "100:8", "rC", 9).unwrap(),
        Some("rA".into())
    );
}
