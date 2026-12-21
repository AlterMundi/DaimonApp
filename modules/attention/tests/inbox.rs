//! The `matrix_inbox` source against the real core (#1823 P4, design §9.4,
//! §10.3): pages from the committed cursor, per-message obligations,
//! replies reserved before dispatch and reconciled, never replayed, and
//! the inventory's inbox member.

#![allow(
    missing_docs,
    clippy::needless_pass_by_value,
    clippy::items_after_statements
)]

#[path = "../../../crates/daimon-core/tests/common/mod.rs"]
mod common;

use common::{Sim, c};
use daimon_attention::config::{BacklogLimits, BatchLimits, InboxOwner};
use daimon_attention::driver::{self, DirPinner, MODULE, Stepped};
use daimon_attention::inbox::{self, Handling, InboxRead, ReplyState};
use daimon_attention::source::{Observation, Read};
use daimon_attention::state::{Body, Review};
use daimon_attention::transfer::{self, Binding};
use daimon_attention::{AttentionConfig, SourceConfig, SourceKind};
use daimon_core::ids::SessionId;
use daimon_core::model::{InterruptCause, ResultPart, TurnResult};
use serde_json::{Value, json};

fn me() -> InboxOwner {
    InboxOwner {
        being_ref: "dm:being:v1:me".into(),
        embodiment_id: "embodiment:me".into(),
    }
}

fn peer() -> InboxOwner {
    InboxOwner {
        being_ref: "dm:being:v1:peer".into(),
        embodiment_id: "embodiment:peer".into(),
    }
}

fn uuid(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

fn item(seq: u64, author: &InboxOwner, text: &str) -> Value {
    json!({"inbox_sequence": seq, "message_id": uuid(seq), "message_hash": format!("{seq:064x}"),
           "author": author, "thread_id": uuid(1000 + seq), "destination": null,
           "response_context": null, "coordination": null, "text": text, "state": "available"})
}

fn page(after: u64, items: Vec<Value>) -> Value {
    let next = items
        .last()
        .and_then(|i| i["inbox_sequence"].as_u64())
        .unwrap_or(after);
    json!({"schema": inbox::PAGE_SCHEMA, "source": me(), "channel_id": "tribe", "after": after,
           "next_cursor": next, "page_full": items.len() == 3, "items": items,
           "meaning": "fixture"})
}

struct Rig {
    s: Sim,
    sid: SessionId,
    pinner: DirPinner,
    _dir: tempfile::TempDir,
    config: AttentionConfig,
}

fn source(owner: InboxOwner, exclude: Vec<String>) -> SourceConfig {
    SourceConfig {
        id: "tribe".into(),
        kind: SourceKind::MatrixInbox {
            command: vec!["/bin/false".into()],
            owner,
            channel_id: "tribe".into(),
            timeout_ms: 1_000,
            exclude,
        },
        min_severity: None,
        remind_after_ms: None,
        every_crossing: true,
        instructions_version: None,
        instructions_bytes: None,
    }
}

fn rig_with(backlog: usize, exclude: Vec<String>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Sim::new();
    let sid = s.conversation("t", "alpha");
    let config = AttentionConfig {
        conversation: "t".into(),
        interval_ms: 1_000,
        stuck_after_ms: 60_000,
        max_wakes_per_hour: 12,
        batch: BatchLimits::default(),
        backlog: BacklogLimits {
            max_items: backlog,
            max_bytes: 32 * 1024,
        },
        provenance: None,
        transfer_required: false,
        sources: vec![source(me(), exclude)],
    };
    config.validate().unwrap();
    let pinner = DirPinner {
        staging: dir.path().join("staging"),
        store: dir.path().join("store"),
    };
    let t = s.t();
    driver::prepare(&mut s.core, t, &config, 0).unwrap();
    Rig {
        s,
        sid,
        pinner,
        _dir: dir,
        config,
    }
}

fn rig() -> Rig {
    rig_with(32, Vec::new())
}

impl Rig {
    fn step_with(&mut self, read: InboxRead) -> Stepped {
        let obs = [Observation {
            source: "tribe".into(),
            at: self.s.now,
            read: Read::Inbox(read),
        }];
        self.step_obs(&obs)
    }

    fn step_obs(&mut self, obs: &[Observation]) -> Stepped {
        let snap = driver::snapshot(&self.s.core, &self.config, 0).unwrap();
        let t = self.s.t();
        let r = driver::step(
            &mut self.s.core,
            t,
            &self.config,
            snap,
            obs,
            Some(&self.pinner),
        )
        .unwrap();
        self.s.drain();
        r
    }

    fn pages(&mut self, after: u64, pages: Vec<Value>) -> Stepped {
        self.step_with(InboxRead {
            after,
            pages,
            ..InboxRead::default()
        })
    }

    fn body(&self) -> Body {
        serde_json::from_value(self.s.core.module_record(&c("t"), MODULE).unwrap().body).unwrap()
    }

    fn inbox(&self) -> inbox::InboxState {
        self.body().sources["tribe"].inbox.clone().unwrap()
    }

    fn handling(&self, n: u64) -> Handling {
        self.inbox().messages[&uuid(n)].handling
    }

    fn pending_keys(&self) -> Vec<String> {
        self.body()
            .pending
            .map(|b| b.members.into_iter().map(|m| m.key).collect())
            .unwrap_or_default()
    }

    fn serve(&mut self, result: TurnResult) {
        let sid = self.sid.clone();
        let (turn, _) = self.s.start(&sid);
        self.s.outcome(&sid, &turn, result);
    }

    fn answer(&mut self) {
        self.serve(TurnResult::Completed {
            parts: vec![ResultPart {
                text: "seen".into(),
                audience: None,
            }],
            files: Vec::new(),
        });
    }

    fn health(&self) -> Value {
        daimon_attention::health::health(
            &self.s.core,
            daimon_core::ids::Timestamp(self.s.now),
            &self.config,
        )
    }

    fn position(&self) -> inbox::Position {
        inbox::positions(&self.s.core, &self.config, Some(&self.pinner), self.s.now)
            .remove("tribe")
            .unwrap()
    }
}

/// A peer original is offered once, under its message id; the cursor is
/// committed with it; self-authored and excluded originals are passed and
/// counted, never offered.
#[test]
fn a_message_is_offered_once_under_its_id_with_its_cursor() {
    let mut r = rig_with(32, vec![uuid(3)]);
    let stepped = r.pages(
        0,
        vec![page(
            0,
            vec![
                item(1, &me(), "my own"),
                item(2, &peer(), "hello there"),
                item(3, &peer(), "excluded"),
            ],
        )],
    );
    let (_, original) = stepped.admitted.expect("a batch");
    let keys = r.pending_keys();
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert!(keys[0].ends_with(&format!(":msg:{}", uuid(2))), "{keys:?}");
    let text = r.s.original(&original).text.clone();
    assert!(
        text.contains("hello there") && text.contains("dm:being:v1:peer"),
        "{text}"
    );
    assert!(
        !text.contains("my own") && !text.contains("excluded"),
        "{text}"
    );
    let i = r.inbox();
    assert_eq!(
        (i.cursor, i.own, i.excluded, i.messages.len()),
        (3, 1, 1, 1)
    );
    assert_eq!(r.handling(2), Handling::Offered);
    r.answer();
    let stepped = r.pages(3, vec![page(3, vec![])]);
    assert_eq!(stepped.settled.unwrap().review, Review::Reviewed);
    assert_eq!(r.handling(2), Handling::Reviewed);
    // Nothing new: nothing offered again.
    assert!(r.pages(3, vec![page(3, vec![])]).admitted.is_none());
    assert_eq!(r.health()["state"], "healthy", "{}", r.health());
}

/// A page that does not start at the committed cursor, or any invalid
/// event in it, retains nothing and moves nothing; a mail original carries
/// its job phase.
#[test]
fn a_stale_or_invalid_page_retains_nothing() {
    let mut r = rig();
    r.pages(0, vec![page(0, vec![item(1, &peer(), "one")])]);
    assert_eq!(r.inbox().cursor, 1);
    // A read that began before the commit (the old cursor) is not applied.
    r.pages(
        0,
        vec![page(
            0,
            vec![item(1, &peer(), "one"), item(2, &peer(), "two")],
        )],
    );
    assert_eq!(r.inbox().cursor, 1);
    assert_eq!(r.inbox().messages.len(), 1);
    // An event with a bad digest: the whole page is refused.
    let mut bad = item(2, &peer(), "two");
    bad["message_hash"] = json!("nothex");
    r.pages(1, vec![page(1, vec![bad])]);
    assert_eq!(r.inbox().cursor, 1);
    let h = r.health();
    assert_eq!(h["sources"]["tribe"]["state"], "failing", "{h}");
    // A valid one goes on, and a mail original is a pending job.
    let mut mail = item(2, &peer(), "mail");
    mail["mailbox"] = json!(true);
    r.pages(1, vec![page(1, vec![mail])]);
    let i = r.inbox();
    assert_eq!(i.cursor, 2);
    assert_eq!(i.messages[&uuid(2)].job(), Some("pending"));
}

/// Retained originals wait for room in their share; across a restart (a
/// new snapshot, no read) each is offered exactly once, and the old page
/// is never re-read past the committed cursor.
#[test]
fn a_restart_neither_replays_nor_loses() {
    let mut r = rig_with(1, Vec::new());
    r.pages(
        0,
        vec![page(
            0,
            vec![
                item(1, &peer(), "one"),
                item(2, &peer(), "two"),
                item(3, &peer(), "three"),
            ],
        )],
    );
    let i = r.inbox();
    assert_eq!(
        i.cursor, 3,
        "the cursor passes what is retained, waiting or not"
    );
    assert_eq!(r.handling(1), Handling::Offered);
    assert_eq!(r.handling(3), Handling::Waiting);
    let mut offered = r.pending_keys();
    for _ in 0..4 {
        if r.pending_keys().is_empty() {
            break;
        }
        r.answer();
        // A restart: no read, only the committed record.
        r.step_obs(&[]);
        offered.extend(r.pending_keys());
        // The read that began before the restart, at the old cursor.
        r.pages(0, vec![page(0, vec![item(1, &peer(), "one")])]);
    }
    offered.sort();
    offered.dedup();
    assert_eq!(offered.len(), 3, "{offered:?}");
    for n in 1..=3 {
        assert_eq!(r.handling(n), Handling::Reviewed, "{n}");
    }
    assert_eq!(r.inbox().cursor, 3);
    assert!(r.health()["sources"]["tribe"]["backlog_full"] == false);
}

/// An interrupted batch's originals are unreconciled, never offered again
/// on that inference (review #1855 §1), and a later answer reviews them.
#[test]
fn an_interrupted_batch_leaves_its_messages_unreconciled() {
    let mut r = rig();
    r.pages(0, vec![page(0, vec![item(1, &peer(), "one")])]);
    r.serve(TurnResult::Interrupted {
        cause: InterruptCause::Requested,
        parts: Vec::new(),
    });
    let stepped = r.pages(1, vec![page(1, vec![])]);
    assert_eq!(stepped.settled.unwrap().review, Review::Dropped);
    assert_eq!(r.handling(1), Handling::Unreconciled);
    assert!(r.inbox().messages[&uuid(1)].job().is_none());
    assert!(r.pages(1, vec![page(1, vec![])]).admitted.is_none());
}

/// A reply is reserved durably before its dispatch; an ambiguous dispatch
/// leaves it uncertain; the same text never dispatches again and another
/// text is refused; inspection finds the receipt and reconciles it.
#[test]
fn an_ambiguous_reply_is_reconciled_never_replayed() {
    let mut r = rig();
    r.pages(0, vec![page(0, vec![item(1, &peer(), "a question")])]);
    let t = r.s.t();
    let intent = inbox::reserve(
        &mut r.s.core,
        t,
        &r.config,
        0,
        ("tribe", &uuid(1), "an answer"),
        &r.pinner,
    )
    .unwrap();
    assert!(intent.fresh);
    assert_eq!(intent.input["parent"], item(1, &peer(), "a question"));
    assert_eq!(intent.input["text"], "an answer");
    // Reserved before any dispatch: in the record.
    let reply = r.inbox().messages[&uuid(1)].reply.clone().unwrap();
    assert_eq!(reply.state, ReplyState::Reserved);
    let t = r.s.t();
    let state = inbox::outcome(
        &mut r.s.core,
        t,
        &r.config,
        0,
        &intent,
        Err("the Matrix host outcome is unconfirmed".into()),
    )
    .unwrap();
    assert!(matches!(state, ReplyState::Uncertain { .. }));
    // The same text: the reservation, never a second dispatch.
    let t = r.s.t();
    let again = inbox::reserve(
        &mut r.s.core,
        t,
        &r.config,
        0,
        ("tribe", &uuid(1), "an answer"),
        &r.pinner,
    )
    .unwrap();
    assert!(!again.fresh && again.send_id == intent.send_id);
    let t = r.s.t();
    assert!(
        inbox::reserve(
            &mut r.s.core,
            t,
            &r.config,
            0,
            ("tribe", &uuid(1), "another"),
            &r.pinner
        )
        .is_err()
    );
    // Unsent is not accepted before the deadline.
    let generation =
        r.s.core
            .module_record(&c("t"), MODULE)
            .unwrap()
            .control_generation;
    let t = r.s.t();
    assert!(
        inbox::reconcile_reply(
            &mut r.s.core,
            t,
            &r.config,
            0,
            ("tribe", &uuid(1)),
            false,
            generation
        )
        .is_err()
    );
    assert!(
        r.health()["reasons"]
            .to_string()
            .contains("reply_uncertain:tribe")
    );
    // The next read inspects it and finds the receipt.
    let p = r.position();
    assert_eq!(p.inspect.len(), 1);
    assert_eq!(p.inspect[0]["send_id"], intent.send_id.as_str());
    let receipt = json!({"schema": inbox::OUTCOME_SCHEMA, "send_id": intent.send_id,
        "parent_message_id": uuid(1),
        "delivery": {"send_id": intent.send_id, "message_id": uuid(77), "message_hash": "e".repeat(64)}});
    r.step_with(InboxRead {
        after: 1,
        pages: vec![page(1, vec![])],
        receipts: vec![(intent.send_id.clone(), receipt)],
        ..InboxRead::default()
    });
    let reply = r.inbox().messages[&uuid(1)].reply.clone().unwrap();
    assert!(
        matches!(reply.state, ReplyState::Sent { ref message_id, .. } if *message_id == uuid(77))
    );
    assert!(r.position().inspect.is_empty());
}

/// A configured owner or channel other than the one recorded with the
/// cursor is never read from that cursor: the read fails and health names
/// the mismatch.
#[test]
fn an_owner_change_never_rebases_the_cursor() {
    let mut r = rig();
    r.pages(0, vec![page(0, vec![item(1, &peer(), "one")])]);
    r.config.sources = vec![source(peer(), Vec::new())];
    let t = r.s.t();
    driver::prepare(&mut r.s.core, t, &r.config, 0).unwrap();
    let p = r.position();
    assert!(p.mismatch.is_some(), "{p:?}");
    let h = r.health();
    assert!(
        h["reasons"]
            .to_string()
            .contains("inbox_owner_mismatch:tribe"),
        "{h}"
    );
    let mut reader = driver::sources(&r.config).remove(0);
    reader.seek(&p);
    let o = reader.poll(r.s.now);
    assert!(matches!(o.read, Read::Failed { .. }));
}

fn msg(n: u64, handling: &str, extra: Value) -> Value {
    let mut m = json!({"message_id": uuid(n), "inbox_sequence": n,
        "message_hash": format!("{n:064x}"), "author": peer(), "thread_id": uuid(1000 + n),
        "handling": handling, "item": item(n, &peer(), &format!("text {n}"))});
    if let Value::Object(e) = extra {
        for (k, v) in e {
            m[k] = v;
        }
    }
    m
}

fn retained_key(n: u64) -> String {
    format!("attention:tribe:n8:msg:{}", uuid(n))
}

/// A v2 inventory whose inbox holds one original in each state: 2
/// unreconciled (batch `old1`), 3 reviewed as mail with an uncertain reply,
/// 4 unhandled, 5 retained (its offer whole in `offers`).
fn full() -> Value {
    json!({"schema": transfer::SCHEMA, "conversation": "t", "producer": "old", "generation": 1,
        "binding": "b", "next_seq": 9,
        "sources": {"tribe": {"inbox": {"owner": me(), "channel_id": "tribe", "cursor": 6,
            "own": 1, "messages": [
                msg(2, "unreconciled", json!({"key": "k2", "batch": "old1"})),
                msg(3, "reviewed", json!({"mailbox": true, "job": "retired",
                    "item": {"inbox_sequence": 3, "message_id": uuid(3),
                        "message_hash": format!("{:064x}", 3), "author": peer(),
                        "thread_id": uuid(1003), "destination": null, "response_context": null,
                        "coordination": null, "text": "seen", "state": "available",
                        "mailbox": true},
                    "attempts": 1,
                    "reply": {"send_id": uuid(900), "state": "reserved", "text": "my reply",
                              "effect_not_after_ms": 1}})),
                msg(4, "unhandled", json!({})),
                msg(5, "retained", json!({"key": retained_key(5)})),
            ]}}},
        "unreconciled": [{"batch": "old1", "dedup": "heartbeat:old1", "members": ["k2"],
            "size": 1, "pins": [], "review": "unreviewed", "phase": "uncertain",
            "admitted_at": 1, "settled_at": 2}],
        "offers": [{"key": retained_key(5), "source": "tribe", "kind": "opened",
            "item": format!("tribe\nmatrix\n{}", uuid(5)),
            "text": format!("tribe · Matrix message {} carried", uuid(5)), "observed_at": 1}]})
}

fn binding() -> Binding {
    Binding {
        producer: "old".into(),
        generation: 1,
        binding: "b".into(),
        owner_revision: 0,
    }
}

fn no_files(_: &str) -> Result<Vec<u8>, String> {
    Err("no files".into())
}

impl Rig {
    fn import(&mut self, inv: &Value) -> Result<(), driver::StepError> {
        let t = self.s.t();
        transfer::import(
            &mut self.s.core,
            t,
            &self.config,
            inv.to_string().as_bytes(),
            &binding(),
            &no_files,
            &self.pinner,
        )
        .map(|_| ())
    }

    fn verify(&mut self, inv: &Value) -> transfer::Verified {
        let t = self.s.t();
        transfer::verify(
            &mut self.s.core,
            t,
            &self.config,
            inv.to_string().as_bytes(),
            &binding(),
            &self.pinner,
        )
        .unwrap()
    }

    fn generation(&self) -> u64 {
        self.s
            .core
            .module_record(&c("t"), MODULE)
            .unwrap()
            .control_generation
    }
}

/// The inventory's inbox member carries every obligation, exactly: each
/// handling, the job phase, an open reply (imported uncertain: inspected,
/// never resent), the retained original's offer whole; the unhandled one is
/// offered under its id after the inventory's sequence; the reverse export
/// gives the same obligations back and imports cleanly into another core.
#[test]
fn the_inventory_carries_inbox_obligations_both_ways() {
    let mut r = rig();
    let inv = full();
    r.import(&inv).unwrap();
    let v = r.verify(&inv);
    assert!(v.clean, "{v:?}");
    let i = r.inbox();
    assert_eq!((i.cursor, i.own), (6, 1));
    assert_eq!(r.handling(2), Handling::Unreconciled);
    assert_eq!(r.handling(4), Handling::Waiting);
    assert_eq!(r.handling(5), Handling::Retained);
    assert!(matches!(
        i.messages[&uuid(3)].reply.as_ref().unwrap().state,
        ReplyState::Uncertain { .. }
    ));
    assert_eq!(r.position().inspect.len(), 1, "the open reply is inspected");
    // The first step offers the retained original (its key) and the
    // unhandled one (a new key after the inventory's sequence).
    r.pages(6, vec![page(6, vec![])]);
    let keys = r.pending_keys();
    assert!(keys.contains(&retained_key(5)), "{keys:?}");
    assert!(
        keys.iter()
            .any(|k| k.contains(":n10:msg:") && k.ends_with(&uuid(4))),
        "{keys:?}"
    );
    assert_eq!(r.handling(5), Handling::Offered);
    r.answer();
    r.pages(6, vec![page(6, vec![])]);
    assert_eq!(r.handling(4), Handling::Reviewed);
    // The way back: paused, given back, exported whole.
    let t = r.s.t();
    let g = driver::control(&mut r.s.core, t, &r.config, 0, true, None).unwrap();
    let t = r.s.t();
    transfer::give_back(&mut r.s.core, t, &r.config, 0, g).unwrap();
    let t = r.s.t();
    let out = transfer::export(&mut r.s.core, t, &r.config, 0, "new", 2, "b", &r.pinner).unwrap();
    let back: transfer::Inventory = serde_json::from_slice(&out.bytes).unwrap();
    let carried = back.sources["tribe"].inbox.clone().unwrap();
    assert_eq!((carried.cursor, carried.own), (6, 1));
    let m = |n: u64| {
        carried
            .messages
            .iter()
            .find(|m| m.message_id == uuid(n))
            .unwrap()
            .clone()
    };
    assert_eq!(
        (
            m(2).handling.as_str(),
            m(2).batch.as_deref(),
            m(2).key.as_deref()
        ),
        ("unreconciled", Some("old1"), Some("k2"))
    );
    assert_eq!(m(3).job.as_deref(), Some("retired"));
    let reply = m(3).reply.unwrap();
    assert_eq!(
        (reply.state.as_str(), reply.text.as_deref()),
        ("uncertain", Some("my reply"))
    );
    assert_eq!(m(4).handling, "reviewed");
    assert_eq!(m(4).item.unwrap()["text"], "text 4");
    assert!(back.offers.is_empty());
    // Another core takes it back and verifies it exactly.
    let mut o = rig();
    let b = Binding {
        producer: "new".into(),
        generation: 2,
        binding: "b".into(),
        owner_revision: 0,
    };
    let t = o.s.t();
    transfer::import(
        &mut o.s.core,
        t,
        &o.config,
        &out.bytes,
        &b,
        &no_files,
        &o.pinner,
    )
    .unwrap();
    let t = o.s.t();
    let v = transfer::verify(&mut o.s.core, t, &o.config, &out.bytes, &b, &o.pinner).unwrap();
    assert!(v.clean, "{v:?}");
    assert_eq!(o.inbox().messages.len(), 4);
}

/// Every way an inbox member can fail to account for itself is refused
/// before anything is written: the record stays exactly as it was.
#[test]
fn an_inventory_inbox_that_does_not_account_for_itself_is_refused() {
    let mut r = rig();
    let before = r.s.core.module_record(&c("t"), MODULE).unwrap();
    let with = |f: &dyn Fn(&mut Value)| {
        let mut v = full();
        f(&mut v);
        v
    };
    let msgs = |v: &mut Value| v["sources"]["tribe"]["inbox"]["messages"].clone();
    let cases: Vec<(&str, Value)> = vec![
        (
            "no inbox baseline",
            with(&|v| v["sources"]["tribe"] = json!({})),
        ),
        (
            "unhandled without its item",
            with(&|v| v["sources"]["tribe"]["inbox"]["messages"][2]["item"] = Value::Null),
        ),
        (
            "beyond the cursor",
            with(&|v| v["sources"]["tribe"]["inbox"]["cursor"] = json!(4)),
        ),
        (
            "retained without its offer",
            with(&|v| v["offers"] = json!([])),
        ),
        (
            "unreconciled outside its batch",
            with(&|v| v["sources"]["tribe"]["inbox"]["messages"][0]["key"] = json!("k9")),
        ),
        (
            "a job phase not following its handling",
            with(&|v| v["sources"]["tribe"]["inbox"]["messages"][1]["job"] = json!("pending")),
        ),
        (
            "an open reply without its text",
            with(&|v| {
                v["sources"]["tribe"]["inbox"]["messages"][1]["reply"]["text"] = Value::Null;
            }),
        ),
        (
            "an original named twice",
            with(&|v| {
                let mut m = msgs(v);
                let dup = m[2].clone();
                m.as_array_mut().unwrap().push(dup);
                v["sources"]["tribe"]["inbox"]["messages"] = m;
            }),
        ),
        (
            "another owner",
            with(&|v| v["sources"]["tribe"]["inbox"]["owner"] = json!(peer())),
        ),
        (
            "a self-authored original retained",
            with(&|v| v["sources"]["tribe"]["inbox"]["messages"][2]["author"] = json!(me())),
        ),
    ];
    for (what, inv) in cases {
        assert!(r.import(&inv).is_err(), "{what}: imported");
        let now = r.s.core.module_record(&c("t"), MODULE).unwrap();
        assert_eq!(
            (now.revision, &now.body),
            (before.revision, &before.body),
            "{what}: the record changed"
        );
    }
    assert!(r.import(&full()).is_ok());
}

/// Inbox obligations given back stay in the record until a forward import
/// retires their export (review #1857 §3): an open reply alone is work.
#[test]
fn a_given_back_inbox_keeps_its_obligations_until_retired() {
    let mut r = rig();
    let mut inv = full();
    inv["sources"]["tribe"]["inbox"]["messages"] =
        json!([inv["sources"]["tribe"]["inbox"]["messages"][1].clone()]);
    inv["unreconciled"] = json!([]);
    inv["offers"] = json!([]);
    r.import(&inv).unwrap();
    assert!(r.verify(&inv).clean);
    let t = r.s.t();
    let g = driver::control(&mut r.s.core, t, &r.config, 0, true, None).unwrap();
    let t = r.s.t();
    transfer::give_back(&mut r.s.core, t, &r.config, 0, g).unwrap();
    assert!(r.body().backlog.is_empty() && r.body().unreconciled.is_empty());
    let mut next = inv.clone();
    next["generation"] = json!(2);
    next["sources"]["tribe"]["inbox"]["messages"] = json!([]);
    let t = r.s.t();
    let refused = transfer::import(
        &mut r.s.core,
        t,
        &r.config,
        next.to_string().as_bytes(),
        &Binding {
            generation: 2,
            ..binding()
        },
        &no_files,
        &r.pinner,
    );
    assert!(refused.is_err(), "the open reply was dropped");
    assert!(r.inbox().messages[&uuid(3)].reply.is_some());
}

/// An operator re-offer of an interrupted batch keeps its inbox originals:
/// each is retained again under its new key and offered, never dropped as
/// "closed" (an inbox original has no tracked item).
#[test]
fn a_reoffered_inbox_original_is_retained_again() {
    let mut r = rig();
    r.pages(0, vec![page(0, vec![item(1, &peer(), "one")])]);
    r.serve(TurnResult::Interrupted {
        cause: InterruptCause::Requested,
        parts: Vec::new(),
    });
    r.pages(1, vec![page(1, vec![])]);
    assert_eq!(r.handling(1), Handling::Unreconciled);
    let batch = r.body().unreconciled[0].batch.clone();
    let g = r.generation();
    let t = r.s.t();
    driver::reconcile(
        &mut r.s.core,
        t,
        &r.config,
        0,
        &batch,
        true,
        g,
        Some(&r.pinner),
    )
    .unwrap();
    assert_eq!(r.handling(1), Handling::Retained);
    let key = r.inbox().messages[&uuid(1)].key.clone().unwrap();
    assert!(key.contains(":again:"), "{key}");
    r.pages(1, vec![page(1, vec![])]);
    assert_eq!(r.pending_keys(), vec![key]);
    assert_eq!(r.handling(1), Handling::Offered);
}

/// The host command runs once per call, within its deadline; a failed or
/// silent host is never a page.
#[cfg(unix)]
#[test]
fn the_host_runs_once_within_its_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let script = |name: &str, body: &str| {
        let p = dir.path().join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        vec![p.to_string_lossy().into_owned()]
    };
    let echo = script(
        "echo",
        "read -r input; echo \"{\\\"mode\\\": \\\"$1\\\", \\\"input\\\": $input}\"",
    );
    let v = inbox::host(&echo, "--inbox", &json!({"after": 3}), 5_000).unwrap();
    assert_eq!(v, json!({"mode": "--inbox", "input": {"after": 3}}));
    let fail = script("fail", "exit 1");
    assert!(
        inbox::host(&fail, "--inbox", &json!({}), 5_000)
            .unwrap_err()
            .contains("unconfirmed")
    );
    let slow = script("slow", "sleep 5");
    let started = std::time::Instant::now();
    assert!(
        inbox::host(&slow, "--inbox", &json!({}), 200)
            .unwrap_err()
            .contains("deadline")
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
}
