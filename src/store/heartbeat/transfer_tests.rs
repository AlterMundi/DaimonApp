//! The old engine's inventory export and reverse import (#1823 P6b).
use super::*;
use crate::interaction::InputReference;
use crate::store::workflows::WorkflowReturn;

const H: i64 = 100;

fn entry() -> SessionKey {
    SessionKey::new(100, Some(1))
}

struct Rig {
    _file: tempfile::NamedTempFile,
    dir: tempfile::TempDir,
    store: Store,
    session: i64,
}

fn rig() -> Rig {
    let file = tempfile::NamedTempFile::new().unwrap();
    let store = Store::open(file.path(), &[100], &crate::store::tests::defaults()).unwrap();
    store
        .ensure_session(entry(), 100, &crate::store::tests::defaults())
        .unwrap();
    store.set_session_codex_thread(entry(), "native").unwrap();
    store.configure_test_heartbeat_producer(H, entry());
    let session = {
        let conn = store.conn.lock().unwrap();
        super::super::super::presentation::entry_on(&conn, H, entry())
            .unwrap()
            .0
    };
    Rig {
        _file: file,
        dir: tempfile::tempdir().unwrap(),
        store,
        session,
    }
}

impl Rig {
    /// Edits the producer, written as it is (no capacity check: a test
    /// needs more returns than a finite producer keeps).
    fn edit(&self, f: impl FnOnce(&mut producer::Parent)) {
        let conn = self.store.conn.lock().unwrap();
        let mut p = producer::load(&conn, H, self.session).unwrap().unwrap();
        f(&mut p);
        conn.execute(
            "UPDATE bot_state SET value=?2 WHERE key=?1",
            params![
                format!("heartbeat_producer:{H}:{}", self.session),
                serde_json::to_string(&p).unwrap()
            ],
        )
        .unwrap();
    }

    fn id(&self, n: u32) -> String {
        format!("heartbeat:{H}:{}:{n}", self.session)
    }

    fn ret(&self, n: u32, phase: &str, offers: &[(&str, &str)], reviewed: bool) -> WorkflowReturn {
        let offers: Vec<_> = offers
            .iter()
            .map(|(k, r)| json!({"key": k, "revision": r, "evidence": {}}))
            .collect();
        serde_json::from_value(json!({
            "id": self.id(n),
            "envelope": {"revision": format!("e{n}"), "offers": offers},
            "phase": phase,
            "local": null,
            "native_turn": null,
            "instance": "i",
            "reported_revision": if reviewed { Some(format!("e{n}")) } else { None },
        }))
        .unwrap()
    }

    fn report(&self, id: &str) -> HeartbeatReportSource {
        let path = self.dir.path().join(format!("{id}.json"));
        if !path.exists() {
            std::fs::copy(fixture("report.json"), &path).unwrap();
        }
        HeartbeatReportSource {
            id: id.into(),
            path,
            pointers: vec!["/incidents".into()],
        }
    }

    fn publish(&self, generation: u64) -> String {
        let binding = self.store.heartbeat_transfer_binding(H, entry()).unwrap();
        self.store
            .heartbeat_transfer_published(H, entry(), generation, &binding, 1)
            .unwrap();
        binding
    }

    fn export(&self, generation: u64) -> Result<HeartbeatExport> {
        self.store
            .heartbeat_transfer_export(H, entry(), generation, Utc::now())
    }

    fn exported(&self, generation: u64, owner: u64) -> HeartbeatExport {
        let out = self.export(generation).unwrap();
        let bytes = serde_json::to_vec_pretty(&out.inventory).unwrap();
        self.store
            .heartbeat_transfer_exported(
                H,
                entry(),
                generation,
                &digest(&bytes),
                Some(owner),
                &out,
                2,
            )
            .unwrap();
        out
    }
}

fn fixture(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/attention-transfer")
        .join(name)
}

fn task(id: &str) -> HeartbeatReviewTask {
    HeartbeatReviewTask {
        cadence: Some(review::ReviewTaskCadence::DailyUtc),
        id: id.into(),
        purpose: HeartbeatPurpose {
            input_ref: InputReference::Telegram(1),
            channel: "telegram:1".into(),
        },
        purpose_revision: "p".into(),
        instructions: "write the day".into(),
        change_source: None,
    }
}

fn with_review(p: &mut producer::Parent, tasks: Vec<HeartbeatReviewTask>) {
    p.review = Some(review::Review {
        contract: HeartbeatReviewContract {
            purpose: HeartbeatPurpose {
                input_ref: InputReference::Telegram(1),
                channel: "telegram:1".into(),
            },
            reports: vec![],
            interval_seconds: 60,
            max_checks: None,
            expires_at_unix_ms: None,
            production: true,
        },
        purpose_revision: "p".into(),
        checks: 0,
        next_check_ms: 0,
        tasks,
    });
}

const PEER: &str = "embodiment:peer";

fn owner() -> crate::store::MatrixAuthor {
    crate::store::MatrixAuthor {
        being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
        embodiment_id: "embodiment:source".into(),
    }
}

fn mid(n: u64) -> String {
    format!("00000000-0000-7000-8000-{n:012x}")
}

/// One page item as the operator returns it.
fn original(n: u64, author: &crate::store::MatrixAuthor) -> Value {
    json!({"inbox_sequence": n, "message_id": mid(n), "message_hash": format!("{n:x}").repeat(64),
        "author": author, "thread_id": mid(0xa00 + n), "destination": null,
        "response_context": null, "coordination": null, "text": format!("hello {n}"),
        "state": "available"})
}

impl Rig {
    /// Configures the inbox of `owner()` on channel `tribe` and retains
    /// originals 1..=6 through the real reader: 1 offered in an unknown
    /// batch, 2 new, 3 with an uncertain reply, 4 self-authored, 5
    /// excluded, 6 answered with a delivery receipt.
    fn inbox(&self) {
        let peer = crate::store::MatrixAuthor {
            being_ref: format!("dm:being:v1:{}", "B".repeat(43)),
            embodiment_id: PEER.into(),
        };
        self.edit(|p| {
            p.contract.matrix_inbox = Some(HeartbeatInboxSource {
                source: owner(),
                channel_id: "tribe".into(),
            });
            p.inbox_excluded = vec![mid(5)];
        });
        let own = owner();
        for after in [0, 3] {
            let s = self
                .store
                .matrix_inbox_selection(H, entry(), owner(), "tribe")
                .unwrap();
            assert_eq!(s.after, after);
            let items: Vec<_> = (after + 1..=after + 3)
                .map(|n| original(n, if n == 4 { &own } else { &peer }))
                .collect();
            let page: crate::store::matrix::inbox::Page = serde_json::from_value(json!({
                "schema": "daimon.matrix-inbox-page/v1", "source": owner(), "channel_id": "tribe",
                "after": after, "next_cursor": after + 3, "page_full": true, "items": items,
                "meaning": "fixture"}))
            .unwrap();
            self.store.matrix_inbox_retain(&s, page).unwrap();
        }
        let conn = self.store.conn.lock().unwrap();
        for (n, handling) in [
            (
                3,
                json!({"phase": "uncertain", "intent": {"send_id": mid(0xc03), "text": "on it",
                "effect_not_after_ms": 1_700_000_000_000_u64}}),
            ),
            (
                6,
                json!({"phase": "submitted", "intent": {"send_id": mid(0xc06), "text": "done",
                "effect_not_after_ms": 1_700_000_000_000_u64},
                "outcome": {"delivery": {"message_id": mid(0xd06), "message_hash": "d".repeat(64)}}}),
            ),
        ] {
            conn.execute(
                "UPDATE interaction_matrix_inbox SET handling=?1 WHERE message_id=?2",
                params![handling.to_string(), mid(n)],
            )
            .unwrap();
        }
    }
}

/// The export of an offered report, a batch with no known outcome and the
/// inbox is exactly the shared fixture the new core's import reads: every
/// source named, items with the module's own revision, the batch whole,
/// the inbox obligations in the inbox source's member.
#[test]
fn the_export_is_the_shared_v2_fixture() {
    let r = rig();
    let source = r.report("incidents");
    let (_, revision) = reports::read(&source).unwrap();
    let reviewed = r.ret(1, "accepted", &[("report:incidents", &revision)], true);
    let m1 = format!("matrix-inbox:{}", mid(1));
    let unknown = r.ret(2, "uncertain", &[(&m1, "r1")], false);
    r.edit(|p| {
        p.contract.reports = vec![source.clone()];
        p.seen.insert("report:incidents".into(), revision.clone());
        p.seen.insert(m1.clone(), "r1".into());
        p.seen
            .insert(format!("matrix-inbox:{}", mid(3)), "r3".into());
        p.native_returns = vec![reviewed, unknown];
    });
    r.inbox();
    r.publish(1);
    let out = r.export(1).unwrap();
    let mut got = serde_json::to_value(&out.inventory).unwrap();
    got["conversation"] = json!("CONVERSATION");
    got["binding"] = json!("BINDING");
    for item in got["sources"]["incidents"]["items"].as_array_mut().unwrap() {
        item["opened_at"] = json!(0);
    }
    for u in got["unreconciled"].as_array_mut().unwrap() {
        u["settled_at"] = json!(0);
    }
    let text = got
        .to_string()
        .replace(&format!("heartbeat:{H}:{}:", r.session), "heartbeat:H:S:");
    let got: Value = serde_json::from_str(&text).unwrap();
    if std::env::var_os("ATTENTION_FIXTURE_WRITE").is_some() {
        std::fs::write(
            fixture("old-export.json"),
            serde_json::to_string_pretty(&got).unwrap() + "\n",
        )
        .unwrap();
    }
    let want: Value =
        serde_json::from_slice(&std::fs::read(fixture("old-export.json")).unwrap()).unwrap();
    assert_eq!(got, want);
    // The document reads back under the shared schema (unknown fields
    // refused there).
    let back: Inventory = serde_json::from_value(want).unwrap();
    assert_eq!(back.schema, INVENTORY_SCHEMA);
    assert_eq!(out.returns.len(), 2);
}

/// A batch that never ran frees its source: no baseline (the new core
/// offers the current state); a schedule slot not offered leaves the
/// current slot to the new core; the binding is the published one.
#[test]
fn what_never_ran_is_offered_by_the_new_core_and_the_binding_holds() {
    let r = rig();
    let source = r.report("incidents");
    let (_, revision) = reports::read(&source).unwrap();
    let unsent = r.ret(
        3,
        "retained_unsent",
        &[("report:incidents", &revision)],
        false,
    );
    r.edit(|p| {
        p.contract.reports = vec![source.clone()];
        p.seen.insert("report:incidents".into(), revision.clone());
        p.native_returns = vec![unsent];
        with_review(p, vec![task("bitacora")]);
    });
    r.publish(1);
    let now = Utc::now();
    let (current, previous) = review::ReviewTaskCadence::DailyUtc.slot_starts_ms(now);
    let out = r.export(1).unwrap();
    assert!(
        out.inventory.sources["incidents"].items.is_empty(),
        "named, with an explicit empty baseline"
    );
    assert!(out.inventory.unreconciled.is_empty(), "nothing ran");
    assert_eq!(
        out.inventory.sources["bitacora"].last_slot,
        Some(previous),
        "the current slot was not offered here"
    );
    assert!(out.notes.iter().any(|n| n.contains("not offered yet")));
    // Offered (the batch that carried it was compacted after it ran).
    r.edit(|p| {
        let review = p.review.clone().unwrap();
        let rev = review::offer_revision(&review.tasks[0], review.checks, now).unwrap();
        p.seen.insert("review-task:bitacora".into(), rev);
    });
    assert_eq!(
        r.export(1).unwrap().inventory.sources["bitacora"].last_slot,
        Some(current)
    );
    // Sources changed after the hold was published: refused.
    r.edit(|p| p.contract.reports.push(r.report("other")));
    let refused = r.export(1).err().unwrap();
    assert!(
        refused.to_string().contains("sources changed"),
        "{refused:#}"
    );
    assert!(r.export(2).is_err(), "no hold at generation 2");
}

/// Over the sixteen unknown outcomes the module carries, the export is
/// refused and names them; the owner settles one and it fits.
#[test]
fn unknown_outcomes_must_fit_and_the_owner_settles_them() {
    let r = rig();
    let returns: Vec<_> = (1..=17)
        .map(|n| r.ret(n, "accepted_terminal_unreviewed", &[], false))
        .collect();
    r.edit(|p| p.native_returns = returns);
    r.publish(1);
    let refused = r.export(1).err().unwrap();
    assert!(refused.to_string().contains("17 batches"), "{refused:#}");
    assert!(refused.downcast_ref::<TransferRefusal>().is_some());
    assert!(
        r.store
            .heartbeat_transfer_settle(H, entry(), "heartbeat:nope")
            .is_err()
    );
    r.store
        .heartbeat_transfer_settle(H, entry(), &r.id(5))
        .unwrap();
    let out = r.export(1).unwrap();
    assert_eq!(out.inventory.unreconciled.len(), 16);
    // A return that carried no offer travels under its own id, whole.
    let first = &out.inventory.unreconciled[0];
    assert_eq!(first.members, vec![r.id(1)]);
    assert_eq!((first.size, first.review.as_str()), (1, "unreviewed"));
    assert!(
        !out.inventory
            .unreconciled
            .iter()
            .any(|u| u.batch == r.id(5))
    );
}

/// A batch as the new core's export writes it, whole.
fn settled(batch: &str, dedup: &str, members: &[&str], phase: &str) -> Value {
    json!({"batch": batch, "dedup": dedup, "members": members, "size": members.len(),
        "pins": [], "review": "unreviewed", "phase": phase, "admitted_at": 1, "settled_at": 2})
}

fn reverse_doc(binding: &str, generation: u64, unreconciled: Value) -> Value {
    json!({"schema": INVENTORY_SCHEMA, "conversation": conversation(entry()), "producer": "new",
        "generation": generation, "binding": binding, "retires": null, "next_seq": 9,
        "paused": true, "control_generation": 4, "charges": [],
        "sources": {"bitacora": {"items": [], "last_slot": review::ReviewTaskCadence::DailyUtc.slot_starts_ms(Utc::now()).0,
            "gap": null, "collections": []}},
        "unreconciled": unreconciled,
        "offers": [{"key": "attention:incidents:n8:gap:1", "source": "gap-src", "kind": "gap",
            "replaces": null, "item": null, "severity": null, "text": "4 changes lost",
            "observed_at": 5, "pinned": null}],
        "attachments": []})
}

fn reverse(_r: &Rig, binding: &str, generation: u64, unreconciled: Value) -> Vec<u8> {
    reverse_doc(binding, generation, unreconciled)
        .to_string()
        .into_bytes()
}

/// The reverse import is bound to the hold; a batch the new core carried
/// back is reconciled under its original id when this engine's late
/// receipt reviewed it, raised otherwise; a slot the new core offered is
/// not offered again; verify needs the same document; release waits for
/// it once the ownership moved.
#[test]
fn the_reverse_import_is_bound_reconciles_late_receipts_and_gates_release() {
    let r = rig();
    let unknown = r.ret(2, "uncertain", &[("matrix-inbox:m1", "r1")], false);
    r.edit(|p| {
        p.native_returns = vec![unknown];
        with_review(p, vec![task("bitacora")]);
    });
    let binding = r.publish(3);
    // Nothing exported yet: nothing to import back; release is free.
    assert!(
        r.store
            .heartbeat_transfer_import(H, entry(), b"{}", Some(5), Utc::now())
            .is_err()
    );
    assert_eq!(
        r.store
            .heartbeat_transfer_may_release(H, entry(), Some(5))
            .unwrap(),
        Ok(Some(3))
    );
    r.exported(3, 5);
    // Not moved since the export: release is still free.
    assert!(
        r.store
            .heartbeat_transfer_may_release(H, entry(), Some(5))
            .unwrap()
            .is_ok()
    );
    // Moved (to the new core and back): held until a verified reverse.
    assert!(
        r.store
            .heartbeat_transfer_may_release(H, entry(), Some(7))
            .unwrap()
            .is_err()
    );
    // A late receipt under the original id, after the export.
    r.edit(|p| p.native_returns[0].reported_revision = Some("e2".into()));
    let status = r.store.heartbeat_transfer_status(H, entry()).unwrap();
    assert_eq!(status["late_receipts"][0]["batch"], json!(r.id(2)));
    assert_eq!(status["late_receipts"][0]["reviewed"], json!(true));

    let carried = json!([
        settled(&r.id(2), &r.id(2), &["matrix-inbox:m1@r1"], "uncertain"),
        settled(
            "b9",
            "attention:batch:b9",
            &["attention:incidents:n3:x"],
            "interrupted"
        )
    ]);
    for (wrong_binding, generation) in [("other", 3), (binding.as_str(), 4)] {
        let bytes = reverse(&r, wrong_binding, generation, carried.clone());
        assert!(
            r.store
                .heartbeat_transfer_import(H, entry(), &bytes, Some(7), Utc::now())
                .is_err()
        );
    }
    let bytes = reverse(&r, &binding, 3, carried);
    let out = r
        .store
        .heartbeat_transfer_import(H, entry(), &bytes, Some(7), Utc::now())
        .unwrap();
    assert_eq!(out["carried"][0]["state"], json!("reconciled:reviewed"));
    assert_eq!(out["carried"][1]["state"], json!("raised"));
    assert_eq!(out["carried"][2]["phase"], json!("offer_not_made"));
    assert_eq!(out["schedules_advanced"], json!(["bitacora"]));
    {
        let conn = r.store.conn.lock().unwrap();
        let p = producer::load(&conn, H, r.session).unwrap().unwrap();
        assert!(p.seen.contains_key("review-task:bitacora"));
    }
    assert!(
        r.store
            .heartbeat_transfer_may_release(H, entry(), Some(7))
            .unwrap()
            .is_err(),
        "imported, not verified"
    );
    assert!(
        r.store
            .heartbeat_transfer_verify(H, entry(), b"{\"other\":1}", 3)
            .is_err()
    );
    r.store
        .heartbeat_transfer_verify(H, entry(), &bytes, 3)
        .unwrap();
    assert!(
        r.store
            .heartbeat_transfer_may_release(H, entry(), Some(7))
            .unwrap()
            .is_ok()
    );
    // The raised batch is settled by the owner after looking at it.
    r.store.heartbeat_transfer_settle(H, entry(), "b9").unwrap();
    let status = r.store.heartbeat_transfer_status(H, entry()).unwrap();
    assert_eq!(status["raised"], json!(1), "the gap offer is still raised");
}

/// The inbox member carries exactly the open obligations: the offered
/// original unreconciled in its batch, the new one unhandled, the one with
/// a reply started and not proved reviewed with its reply uncertain (its
/// text kept to inspect it); self-authored and excluded originals are
/// counted; the answered one is done.
#[test]
fn the_inbox_member_carries_each_open_obligation() {
    let r = rig();
    let m1 = format!("matrix-inbox:{}", mid(1));
    let unknown = r.ret(2, "uncertain", &[(&m1, "r1")], false);
    r.edit(|p| {
        p.seen.insert(m1.clone(), "r1".into());
        p.native_returns = vec![unknown];
    });
    r.inbox();
    r.publish(1);
    let out = r.export(1).unwrap();
    let inbox = out.inventory.sources["tribe"].inbox.clone().unwrap();
    assert_eq!(
        (inbox.cursor, inbox.own, inbox.excluded),
        (6, 1, 1),
        "{inbox:?}"
    );
    let states: Vec<_> = inbox
        .messages
        .iter()
        .map(|m| {
            (
                m.inbox_sequence,
                m.handling.as_str(),
                m.reply.as_ref().map(|r| r.state.as_str()),
            )
        })
        .collect();
    assert_eq!(
        states,
        vec![
            (1, "unreconciled", None),
            (2, "unhandled", None),
            (3, "reviewed", Some("uncertain")),
        ]
    );
    let first = &inbox.messages[0];
    assert_eq!(first.batch.as_deref(), Some(r.id(2).as_str()));
    assert_eq!(first.key.as_deref(), Some(format!("{m1}@r1").as_str()));
    assert!(
        out.inventory.unreconciled[0]
            .members
            .contains(first.key.as_ref().unwrap()),
        "the key is a member of its batch"
    );
    let reply = inbox.messages[2].reply.as_ref().unwrap();
    assert_eq!(
        (reply.send_id.as_str(), reply.text.as_deref()),
        (mid(0xc03).as_str(), Some("on it"))
    );
    assert_eq!(inbox.messages[2].attempts, 1);
    assert_eq!(
        inbox.messages[1].item.as_ref().unwrap()["text"],
        json!("hello 2"),
        "the page item exactly as read"
    );
    // Forgetting the offers and the reply makes those originals open again.
    r.edit(|p| p.seen.clear());
    {
        let conn = r.store.conn.lock().unwrap();
        conn.execute(
            "UPDATE interaction_matrix_inbox SET handling=NULL WHERE message_id=?1",
            params![mid(6)],
        )
        .unwrap();
    }
    assert_eq!(
        r.export(1).unwrap().inventory.sources["tribe"]
            .inbox
            .as_ref()
            .unwrap()
            .messages
            .len(),
        4,
        "an original whose reply never started is open again"
    );
}

/// The reverse inventory's inbox: an original the new core replied to (or
/// may have) is never answered here again, across generations; open ones
/// are named; verify recomputes the obligations from the bytes; pinned
/// evidence this engine cannot keep is refused and both stay held.
#[test]
fn a_reverse_inbox_is_never_answered_twice_and_pins_are_refused() {
    let r = rig();
    r.inbox();
    let binding = r.publish(3);
    r.exported(3, 5);
    let message = |n: u64, handling: &str, reply: Value| {
        let peer = crate::store::MatrixAuthor {
            being_ref: format!("dm:being:v1:{}", "B".repeat(43)),
            embodiment_id: PEER.into(),
        };
        let item = original(n, &peer);
        json!({"message_id": mid(n), "inbox_sequence": n, "message_hash": item["message_hash"],
            "author": peer, "thread_id": item["thread_id"], "mailbox": false,
            "handling": handling, "key": null, "batch": null, "job": null, "item": item,
            "attempts": u32::from(!reply.is_null()), "reply": reply})
    };
    let reply = |state: &str| {
        json!({"send_id": mid(0xe00), "state": state, "text": "seen",
            "effect_not_after_ms": 9, "message_id": null, "message_hash": null})
    };
    let mut doc = reverse_doc(&binding, 3, json!([]));
    doc["sources"]["tribe"] = json!({"items": [], "last_slot": null, "gap": null, "collections": [],
        "inbox": {"owner": owner(), "channel_id": "tribe", "cursor": 9, "own": 1, "excluded": 1,
            "messages": [
                message(2, "reviewed", reply("uncertain")),
                message(7, "unhandled", Value::Null),
                message(8, "reviewed", reply("abandoned"))]}});
    // Pinned evidence: refused, nothing recorded.
    let mut pinned = doc.clone();
    pinned["attachments"] = json!([{"digest": format!("sha256:{}", "e".repeat(64)), "bytes": 3}]);
    let refused = r
        .store
        .heartbeat_transfer_import(
            H,
            entry(),
            pinned.to_string().as_bytes(),
            Some(7),
            Utc::now(),
        )
        .unwrap_err();
    assert!(
        refused.to_string().contains("pinned evidence"),
        "{refused:#}"
    );
    // Another owner's inbox: refused.
    let mut foreign = doc.clone();
    foreign["sources"]["tribe"]["inbox"]["owner"]["embodiment_id"] = json!("embodiment:other");
    assert!(
        r.store
            .heartbeat_transfer_import(
                H,
                entry(),
                foreign.to_string().as_bytes(),
                Some(7),
                Utc::now()
            )
            .is_err()
    );
    let bytes = doc.to_string().into_bytes();
    let out = r
        .store
        .heartbeat_transfer_import(H, entry(), &bytes, Some(7), Utc::now())
        .unwrap();
    assert_eq!(
        out["replies_never_resent"],
        json!([[mid(2), mid(0xe00), "uncertain"]])
    );
    {
        let conn = r.store.conn.lock().unwrap();
        assert!(reply_blocked_on(&conn, H, entry(), &mid(2)).unwrap());
        assert!(
            !reply_blocked_on(&conn, H, entry(), &mid(8)).unwrap(),
            "abandoned after its deadline: may be answered"
        );
    }
    // The same digest with other obligations never verifies (a receipt
    // edited after the import).
    {
        let conn = r.store.conn.lock().unwrap();
        let mut rec = load_record(&conn, H, entry()).unwrap().unwrap();
        rec.reverse.as_mut().unwrap().obligations.open.clear();
        save_record(&conn, H, entry(), &rec).unwrap();
    }
    let refused = r
        .store
        .heartbeat_transfer_verify(H, entry(), &bytes, 3)
        .unwrap_err();
    assert!(refused.to_string().contains("obligations"), "{refused:#}");
    r.store
        .heartbeat_transfer_import(H, entry(), &bytes, Some(8), Utc::now())
        .unwrap();
    r.store
        .heartbeat_transfer_verify(H, entry(), &bytes, 3)
        .unwrap();
    let status = r.store.heartbeat_transfer_status(H, entry()).unwrap();
    assert_eq!(status["retires"], json!(digest(&bytes)));
    // The next generation keeps the block and retires the reverse.
    r.publish(4);
    {
        let conn = r.store.conn.lock().unwrap();
        assert!(reply_blocked_on(&conn, H, entry(), &mid(2)).unwrap());
    }
    assert_eq!(
        r.export(4).unwrap().inventory.retires,
        Some(digest(&bytes)),
        "the forward export names the reverse it retires"
    );
}

#[test]
fn slots_are_named_as_the_new_core_names_them() {
    let at = "2026-11-22T13:05:00Z".parse::<DateTime<Utc>>().unwrap();
    let day = "2026-11-22T00:00:00Z"
        .parse::<DateTime<Utc>>()
        .unwrap()
        .timestamp_millis() as u64;
    assert_eq!(
        review::ReviewTaskCadence::DailyUtc.slot_starts_ms(at),
        (day, day - 86_400_000)
    );
    assert_eq!(
        review::ReviewTaskCadence::TwiceDailyUtc.slot_starts_ms(at),
        (day + 43_200_000, day)
    );
}
