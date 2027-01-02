//! Cross-check of the 2026-12-13 review, the flag store and obligation
//! ledger items:
//!
//! - item 3: compaction never deletes a claimed journal item its engine has
//!   not applied;
//! - item 5: the first admission of an event's effect and the requester's
//!   withdrawal are ordered durably; whichever came first stands;
//! - item 8: the ledger reads `<daimon-result>` by the shared contract
//!   (the same table the core runs);
//! - item 9: a store created before `obligations.epoch` and
//!   `obligations.withdrawn_at` is migrated in one transaction; foreign
//!   keys are enforced.

#[path = "../../daimon-core/tests/common/declaration_cases.rs"]
mod cases;

use daimon_engine_flag::{
    ConversationKey, EffectAdmission, Engine, EntryPoint, EventKind, FlagError, FlagStore,
    IngressKind, Obligation, Request, declaration, declared_disposition, request_content,
};
use rusqlite::Connection;
use serde_json::json;

fn alpha() -> ConversationKey {
    ConversationKey::topic(100, 7)
}

fn obligation() -> Obligation {
    Obligation {
        id: "req-1".into(),
        requester: alpha(),
        executor: ConversationKey::topic(100, 8),
        instruction: "in-1".into(),
        author: json!({"kind": "session_request"}),
        state: "open".into(),
        epoch: "e1".into(),
    }
}

/// A ledger with the obligation and one event of each kind given.
fn ledger(s: &mut FlagStore, events: &[(&str, EventKind)]) {
    s.register_obligation(&obligation(), 1).unwrap();
    for (id, kind) in events {
        s.emit(
            "req-1",
            id,
            *kind,
            &json!({"text": format!("result {id}")}),
            Engine::New,
            2,
        )
        .unwrap();
    }
}

fn steps(s: &FlagStore) -> Vec<(String, Option<String>)> {
    s.effect_order("req-1").unwrap()
}

fn step(name: &str, event: Option<&str>) -> (String, Option<String>) {
    (name.into(), event.map(str::to_owned))
}

/// A request waits until an event other than progress answers it, also one
/// its executor did not confirm; a withdrawn one waits for nothing.
#[test]
fn a_request_waits_until_it_is_answered() {
    let waits = |s: &FlagStore| -> usize { s.unanswered().unwrap().len() };
    let mut s = FlagStore::memory().unwrap();
    ledger(&mut s, &[]);
    assert_eq!(waits(&s), 1);
    ledger(&mut s, &[("p1", EventKind::Progress)]);
    assert_eq!(waits(&s), 1);
    ledger(&mut s, &[("f1", EventKind::FinalUnconfirmed)]);
    assert_eq!(waits(&s), 0);
    assert_eq!(s.obligations_in("open").unwrap().len(), 1);

    let mut s = FlagStore::memory().unwrap();
    ledger(&mut s, &[]);
    s.withdraw(&alpha(), Some("req-1"), 3).unwrap();
    assert_eq!(waits(&s), 0);
}

fn consulted(s: &mut FlagStore) -> (Request, Obligation) {
    let r = Request {
        requester: alpha(),
        consultation: "c-1".into(),
        body: json!({"text": "?"}),
        reason: None,
    };
    s.request(&r, 1).unwrap();
    let mut o = obligation();
    o.author["consultation"] = "c-1".into();
    (r, o)
}

/// Refused or run, never both, in either order and after a reopen: the
/// ledger's row of the request decides (review of #1882).
#[test]
fn a_consultation_is_refused_or_run_never_both() {
    let dir = tempfile::tempdir().unwrap();
    let states = |s: &FlagStore| {
        let refused = ["refused", "closed"].iter().any(|state| {
            let held = s.requests(Some(state), None).unwrap();
            !held.is_empty()
        });
        let runs = s.on_behalf(&alpha(), "req-1").unwrap();
        assert!(!(refused && runs));
        (refused, runs)
    };
    for closed in [false, true] {
        // Refused first, its answer read or not: a registration that comes
        // later opens nothing.
        let path = dir.path().join(format!("refused-{closed}.sqlite"));
        let mut s = FlagStore::open(&path).unwrap();
        let (r, o) = consulted(&mut s);
        assert!(s.settle_request(&r, true, "why").unwrap());
        assert!(!closed || s.settle_request(&r, false, "receipt").unwrap());
        s.register_obligation(&o, 2).unwrap();
        drop(s);
        let mut s = FlagStore::open(&path).unwrap();
        s.register_obligation(&o, 3).unwrap();
        assert_eq!(states(&s), (true, false));
        assert_eq!(s.obligation("req-1").unwrap().unwrap().state, "withdrawn");
    }
    // Taken first: the refusal is not written.
    let mut s = FlagStore::memory().unwrap();
    let (r, o) = consulted(&mut s);
    s.register_obligation(&o, 2).unwrap();
    assert!(!s.settle_request(&r, true, "why").unwrap());
    assert_eq!(states(&s), (false, true));
    // Another obligation for the same consultation opens nothing either.
    let other = Obligation {
        id: "req-2".into(),
        ..o
    };
    s.register_obligation(&other, 3).unwrap();
    assert_eq!(s.obligation("req-2").unwrap().unwrap().state, "withdrawn");
    assert_eq!(states(&s), (false, true));
}

/// An earlier version could register an open obligation for a request it had
/// refused: what it left is never handed (second review of #1882).
#[test]
fn an_open_obligation_an_earlier_version_left_for_a_refused_request_is_never_handed() {
    for closed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flag.sqlite");
        let mut s = FlagStore::open(&path).unwrap();
        let (r, o) = consulted(&mut s);
        assert!(s.settle_request(&r, true, "why").unwrap());
        assert!(!closed || s.settle_request(&r, false, "receipt").unwrap());
        // As that version wrote it: only a withdrawn request was looked at.
        Connection::open(&path)
            .unwrap()
            .execute(
                "INSERT INTO obligations(id, requester, executor, instruction, author, state, created_at, epoch)
                 VALUES(?1, ?2, ?3, ?4, ?5, 'open', 2, ?6)",
                rusqlite::params![
                    o.id,
                    o.requester.as_str(),
                    o.executor.as_str(),
                    o.instruction,
                    o.author.to_string(),
                    o.epoch
                ],
            )
            .unwrap();
        s.register_obligation(&o, 3).unwrap();
        assert!(!s.on_behalf(&alpha(), "req-1").unwrap());
        let why = s.revoked(&o.id).unwrap();
        assert_eq!(why.as_deref(), Some("request refused"));
    }
    // A Stop is named as what it is, and nothing revokes an open one.
    let mut s = FlagStore::memory().unwrap();
    let (_, o) = consulted(&mut s);
    s.register_obligation(&o, 3).unwrap();
    assert_eq!(s.revoked(&o.id).unwrap(), None);
    s.withdraw(&alpha(), None, 4).unwrap();
    let why = s.revoked(&o.id).unwrap();
    assert_eq!(why.as_deref(), Some("request withdrawn"));
}

/// A notice that there is no answer is never the last word: the answer is
/// still looked for, and emitted once, saying that it corrects the notice.
/// After an answer there is no notice (review of #1882).
#[test]
fn an_answer_corrects_the_notice_that_there_was_none() {
    let answer =
        json!({"text": "The answer.", "parts": [{"delivery": "d-1", "text": "The answer."}]});
    let ids = |s: &FlagStore, returned| -> Vec<(Vec<String>, bool)> {
        let taken = s.consultations(returned).unwrap();
        taken.into_iter().map(|c| (c.events, c.ended)).collect()
    };
    let mut s = FlagStore::memory().unwrap();
    let (_, o) = consulted(&mut s);
    s.register_obligation(&o, 7).unwrap();
    assert_eq!(s.consultations(false).unwrap()[0].taken_at, 7);
    let notice = |s: &mut FlagStore, id: &str| {
        s.emit_notice(
            "req-1",
            id,
            EventKind::FinalUnconfirmed,
            "None.",
            Engine::Gateway,
            3,
        )
        .unwrap()
    };
    assert!(notice(&mut s, "n1"));
    assert!(!notice(&mut s, "n1") && !notice(&mut s, "n2"));
    // It waits for nothing, but its answer is still looked for.
    assert!(s.unanswered().unwrap().is_empty());
    assert_eq!(ids(&s, false), [(vec!["n1".to_owned()], true)]);
    let emit = |s: &mut FlagStore, body: &serde_json::Value| {
        s.emit_answer(&o, "a1", EventKind::Completed, body, Engine::Gateway, 4)
    };
    // What comes before the answer does not present itself as the answer.
    let more = json!({"text": "Half done.", "parts": []});
    assert!(
        s.emit_answer(&o, "p1", EventKind::Progress, &more, Engine::Gateway, 4)
            .unwrap()
    );
    assert_eq!(s.obligation_events(&alpha()).unwrap()[1].body, more);
    assert!(emit(&mut s, &answer).unwrap());
    assert!(!emit(&mut s, &answer).unwrap(), "once");
    assert!(matches!(
        emit(&mut s, &json!({"text": "Another.", "parts": []})),
        Err(FlagError::ObligationConflict(_))
    ));
    let events = s.obligation_events(&alpha()).unwrap();
    assert_eq!(events.len(), 3);
    let text = events[2].body["text"].as_str().unwrap();
    assert!(text.contains("corrects the earlier notice") && text.ends_with("The answer."));

    // The answer first: it says nothing of a notice, and none follows, also
    // once it returned; a returned one is looked at when asked for.
    let mut s = FlagStore::memory().unwrap();
    let (_, o) = consulted(&mut s);
    assert!(
        s.emit_answer(&o, "a1", EventKind::Completed, &answer, Engine::Gateway, 4)
            .unwrap()
    );
    assert!(!notice(&mut s, "n1"));
    assert_eq!(s.obligation_events(&alpha()).unwrap()[0].body, answer);
    s.assign(&alpha(), Engine::New, 5).unwrap();
    s.deliver("a1", Engine::New, "receipt", 6).unwrap();
    assert!(ids(&s, false).is_empty());
    assert_eq!(ids(&s, true), [(vec!["a1".to_owned()], true)]);
    assert!(!notice(&mut s, "n1"));

    // A request withdrawn gets no notice.
    let mut s = FlagStore::memory().unwrap();
    let (_, o) = consulted(&mut s);
    s.register_obligation(&o, 2).unwrap();
    s.withdraw(&alpha(), None, 3).unwrap();
    assert!(!notice(&mut s, "n1"));
}

// ---- item 3 ----------------------------------------------------------------

/// A claimed item whose effect is still pending survives compaction and a
/// reopen, and is applied exactly once.
#[test]
fn compaction_keeps_a_claimed_item_until_its_engine_applied_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let k = alpha();
    let seq = {
        let mut s = FlagStore::open(&path).unwrap();
        s.assign(&k, Engine::New, 1).unwrap();
        // The Gateway receives it for a conversation of the new core:
        // journaled for its entry.
        s.admit(
            &k,
            Engine::Gateway,
            EntryPoint::Telegram,
            IngressKind::Human,
            "u-1",
            &json!({"text": "hi"}),
            10,
        )
        .unwrap();
        let taken = s.claim(Engine::New, 20, 10).unwrap();
        assert_eq!(taken.len(), 1);
        assert_eq!(
            s.cursor(&k, Engine::New).unwrap(),
            taken[0].seq,
            "the cursor moved"
        );
        // Its retention has elapsed; it is claimed but not applied.
        assert_eq!(
            s.compact(1_000_000, 100).unwrap(),
            0,
            "a claimed, unapplied item stays"
        );
        taken[0].seq
    };
    let mut s = FlagStore::open(&path).unwrap();
    // After the reopen (a crash before the effect) the engine applies it
    // again, once.
    let again = s.unapplied(Engine::New).unwrap();
    assert_eq!(again.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![seq]);
    assert!(
        s.claim(Engine::New, 30, 10).unwrap().is_empty(),
        "never claimed twice"
    );
    s.ack(Engine::New, seq).unwrap();
    assert!(s.unapplied(Engine::New).unwrap().is_empty(), "applied once");
    // Applied and old enough: now it goes.
    assert_eq!(s.compact(1_000_000, 100).unwrap(), 1);
    assert!(s.journal(&k).unwrap().is_empty());
    assert!(s.unapplied(Engine::New).unwrap().is_empty());
    assert!(s.claim(Engine::New, 40, 10).unwrap().is_empty());
}

// ---- item 5 ----------------------------------------------------------------

/// Withdrawn before any admission: no effect, the suppression is recorded,
/// the executor's result is kept as evidence.
#[test]
fn a_withdrawal_before_the_first_admission_suppresses_the_effect() {
    let mut s = FlagStore::memory().unwrap();
    ledger(&mut s, &[("req-1:completed:o-2", EventKind::Completed)]);
    assert_eq!(
        s.withdraw(&alpha(), None, 5).unwrap(),
        vec!["req-1".to_string()]
    );
    let ev = "req-1:completed:o-2";
    assert_eq!(
        s.admit_effect(ev, Engine::Gateway, 6).unwrap(),
        EffectAdmission::Withdrawn
    );
    // The receiver holds no effect: it records the suppression.
    let r = s
        .deliver(ev, Engine::Gateway, "suppressed:request withdrawn", 7)
        .unwrap();
    assert_eq!(r, "suppressed:request withdrawn");
    assert_eq!(
        s.admit_effect(ev, Engine::Gateway, 8).unwrap(),
        EffectAdmission::Delivered(r.clone()),
        "settled once"
    );
    let events = s.obligation_events(&alpha()).unwrap();
    assert_eq!(events[0].receipt.as_deref(), Some(r.as_str()));
    assert_eq!(
        events[0].body["text"], "result req-1:completed:o-2",
        "the result is kept"
    );
    assert_eq!(
        events[0].obligation.state, "withdrawn",
        "a suppressed completion returns nothing"
    );
    assert_eq!(
        steps(&s),
        vec![step("withdrawn", None), step("suppressed", Some(ev))]
    );
}

/// Delivered before the withdrawal: the effect stands and every later
/// delivery returns the first receipt.
#[test]
fn a_delivery_before_the_withdrawal_keeps_its_first_receipt() {
    let mut s = FlagStore::memory().unwrap();
    ledger(&mut s, &[("req-1:completed:o-2", EventKind::Completed)]);
    let ev = "req-1:completed:o-2";
    assert_eq!(
        s.admit_effect(ev, Engine::Gateway, 5).unwrap(),
        EffectAdmission::Admitted
    );
    assert_eq!(
        s.deliver(ev, Engine::Gateway, "instr-9", 6).unwrap(),
        "instr-9"
    );
    assert!(
        s.withdraw(&alpha(), None, 7).unwrap().is_empty(),
        "already returned"
    );
    assert_eq!(
        s.deliver(ev, Engine::Gateway, "late", 8).unwrap(),
        "instr-9"
    );
    assert_eq!(
        s.deliver(ev, Engine::Gateway, "suppressed:request withdrawn", 9)
            .unwrap(),
        "instr-9"
    );
    assert_eq!(
        s.admit_effect(ev, Engine::Gateway, 10).unwrap(),
        EffectAdmission::Delivered("instr-9".into())
    );
    assert_eq!(s.obligation("req-1").unwrap().unwrap().state, "returned");
    assert_eq!(steps(&s), vec![step("admitted", Some(ev))]);
}

/// Admitted, then withdrawn before the receipt (a crash between the effect
/// and its receipt): the admission came first, so the retry applies and
/// records it; it is never suppressed afterwards.
#[test]
fn an_admission_before_the_withdrawal_is_not_suppressed_by_it() {
    let mut s = FlagStore::memory().unwrap();
    ledger(&mut s, &[("req-1:progress:1", EventKind::Progress)]);
    let ev = "req-1:progress:1";
    assert_eq!(
        s.admit_effect(ev, Engine::Gateway, 5).unwrap(),
        EffectAdmission::Admitted
    );
    assert_eq!(
        s.withdraw(&alpha(), None, 6).unwrap(),
        vec!["req-1".to_string()]
    );
    assert_eq!(
        s.admit_effect(ev, Engine::Gateway, 7).unwrap(),
        EffectAdmission::Admitted
    );
    assert_eq!(
        s.deliver(ev, Engine::Gateway, "instr-3", 8).unwrap(),
        "instr-3"
    );
    assert_eq!(
        s.deliver(ev, Engine::Gateway, "instr-4", 9).unwrap(),
        "instr-3",
        "first receipt"
    );
    assert_eq!(
        steps(&s),
        vec![step("admitted", Some(ev)), step("withdrawn", None)]
    );
}

/// Only the requester's owner admits, as only it delivers.
#[test]
fn only_the_requesters_owner_admits_an_effect() {
    let mut s = FlagStore::memory().unwrap();
    ledger(&mut s, &[("req-1:progress:1", EventKind::Progress)]);
    assert!(s.admit_effect("req-1:progress:1", Engine::New, 5).is_err());
    assert!(s.admit_effect("no-such-event", Engine::Gateway, 5).is_err());
    assert!(steps(&s).is_empty());
}

/// The order is durable: after reopening, an event admitted before the
/// withdrawal is still admitted, one that was not is suppressed.
#[test]
fn the_order_of_admission_and_withdrawal_survives_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let (first, second) = ("req-1:progress:1", "req-1:final:o-1");
    {
        let mut s = FlagStore::open(&path).unwrap();
        ledger(
            &mut s,
            &[
                (first, EventKind::Progress),
                (second, EventKind::FinalUnconfirmed),
            ],
        );
        assert_eq!(
            s.admit_effect(first, Engine::Gateway, 5).unwrap(),
            EffectAdmission::Admitted
        );
    }
    {
        let mut s = FlagStore::open(&path).unwrap();
        assert_eq!(
            s.withdraw(&alpha(), None, 6).unwrap(),
            vec!["req-1".to_string()]
        );
    }
    let mut s = FlagStore::open(&path).unwrap();
    assert_eq!(
        s.admit_effect(first, Engine::Gateway, 7).unwrap(),
        EffectAdmission::Admitted
    );
    assert_eq!(
        s.admit_effect(second, Engine::Gateway, 7).unwrap(),
        EffectAdmission::Withdrawn
    );
    s.deliver(first, Engine::Gateway, "instr-1", 8).unwrap();
    s.deliver(second, Engine::Gateway, "suppressed:request withdrawn", 8)
        .unwrap();
    assert_eq!(
        steps(&s),
        vec![
            step("admitted", Some(first)),
            step("withdrawn", None),
            step("suppressed", Some(second))
        ]
    );
}

// ---- item 8 ----------------------------------------------------------------

/// The ledger reads every shared case as the core does.
#[test]
fn the_ledger_reads_every_shared_case_by_the_contract() {
    for case in cases::CASES {
        let (visible, claim) = declaration(case.text);
        assert_eq!(visible, case.visible, "{}: visible text", case.name);
        assert_eq!(claim.is_some(), case.valid, "{}: validity", case.name);
        let kind = declared_disposition(claim.as_ref(), &cases::NAMES, &cases::REQUESTS);
        assert_eq!(
            kind.map(EventKind::as_str),
            case.disposition,
            "{}: disposition",
            case.name
        );
    }
}

// ---- item 9 ----------------------------------------------------------------

/// The schema of a store created before `obligations.epoch` and
/// `obligations.withdrawn_at`, with one obligation and a delivered event.
fn pre_migration_store(path: &std::path::Path) {
    let c = Connection::open(path).unwrap();
    c.execute_batch(
        "CREATE TABLE owners(conversation TEXT PRIMARY KEY, engine TEXT NOT NULL,
            revision INTEGER NOT NULL, position INTEGER NOT NULL, changed_at INTEGER NOT NULL);
         CREATE TABLE journal(seq INTEGER PRIMARY KEY AUTOINCREMENT, conversation TEXT NOT NULL,
            entry TEXT NOT NULL, kind TEXT NOT NULL, dedup TEXT NOT NULL, payload TEXT NOT NULL, at INTEGER NOT NULL,
            taken_by TEXT, applied INTEGER NOT NULL DEFAULT 0, UNIQUE(conversation, dedup));
         CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO meta(key, value) VALUES('schema', '1');
         CREATE TABLE obligations(id TEXT PRIMARY KEY, requester TEXT NOT NULL, executor TEXT NOT NULL,
            instruction TEXT NOT NULL, author TEXT NOT NULL, state TEXT NOT NULL, created_at INTEGER NOT NULL);
         CREATE TABLE obligation_events(event_id TEXT PRIMARY KEY, obligation TEXT NOT NULL REFERENCES obligations(id),
            kind TEXT NOT NULL, body TEXT NOT NULL, emitted_by TEXT NOT NULL, emitted_at INTEGER NOT NULL,
            receipt TEXT, delivered_by TEXT, delivered_at INTEGER);
         INSERT INTO obligations VALUES('req-1', '100:7', '100:8', 'in-1', '{}', 'open', 1);
         INSERT INTO obligation_events VALUES('req-1:progress:1', 'req-1', 'progress', '{\"text\":\"p\"}', 'new', 2,
            'instr-1', 'old', 3);",
    )
    .unwrap();
}

fn columns(c: &Connection, table: &str) -> Vec<String> {
    let mut q = c.prepare("SELECT name FROM pragma_table_info(?1)").unwrap();
    q.query_map([table], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn a_store_created_before_epoch_and_withdrawal_is_migrated_with_its_ids_and_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    pre_migration_store(&path);
    let mut s = FlagStore::open(&path).unwrap();
    let o = s
        .obligation("req-1")
        .unwrap()
        .expect("the obligation kept its id");
    assert_eq!((o.state.as_str(), o.epoch.as_str()), ("open", ""));
    let events = s.obligation_events(&ConversationKey::new("100:7")).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_id, "req-1:progress:1");
    assert_eq!(
        events[0].receipt.as_deref(),
        Some("instr-1"),
        "the receipt is kept"
    );
    // The migrated columns work: a withdrawal and a new obligation's epoch.
    assert_eq!(
        s.withdraw(&ConversationKey::new("100:7"), None, 9).unwrap(),
        vec!["req-1".to_string()]
    );
    s.register_obligation(&obligation(), 10).unwrap();
    assert_eq!(s.obligation("req-1").unwrap().unwrap().state, "withdrawn");
    drop(s);
    let c = Connection::open(&path).unwrap();
    let cols = columns(&c, "obligations");
    assert!(
        cols.contains(&"epoch".to_string()) && cols.contains(&"withdrawn_at".to_string()),
        "{cols:?}"
    );
    let at: Option<i64> = c
        .query_row(
            "SELECT withdrawn_at FROM obligations WHERE id = 'req-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(at, Some(9));
    let version: String = c
        .query_row("SELECT value FROM meta WHERE key = 'schema'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(version, "3");
    // Opening a migrated store again changes nothing.
    FlagStore::open(&path).unwrap();
}

#[test]
fn a_failed_migration_leaves_the_store_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    pre_migration_store(&path);
    // The migration's last write fails.
    Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TRIGGER refuse BEFORE UPDATE ON meta BEGIN SELECT RAISE(ABORT, 'refused'); END;")
        .unwrap();
    assert!(FlagStore::open(&path).is_err());
    let c = Connection::open(&path).unwrap();
    assert_eq!(
        columns(&c, "obligations"),
        [
            "id",
            "requester",
            "executor",
            "instruction",
            "author",
            "state",
            "created_at"
        ],
        "no column added"
    );
    assert!(columns(&c, "obligation_log").is_empty(), "no table created");
    let row: (String, String) = c
        .query_row("SELECT o.id, e.receipt FROM obligations o JOIN obligation_events e ON e.obligation = o.id", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(row, ("req-1".to_string(), "instr-1".to_string()));
    let version: String = c
        .query_row("SELECT value FROM meta WHERE key = 'schema'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(version, "1");
}

/// An event of an obligation the ledger does not hold is refused: the
/// foreign key is enforced.
#[test]
fn an_event_of_an_unknown_obligation_is_refused() {
    let mut s = FlagStore::memory().unwrap();
    let refused = s.emit(
        "no-such",
        "no-such:progress:1",
        EventKind::Progress,
        &json!({}),
        Engine::New,
        1,
    );
    assert!(refused.is_err());
    assert!(s.obligation_events(&alpha()).unwrap().is_empty());
}

/// Crosscheck review round 2 (#1580 b): while a stop's withdrawal intent is
/// open, the ledger decides nothing for the requester's events: an existing
/// receipt is still honoured, otherwise the effect is deferred (Settling,
/// the event stays pending) until the stop settles, then decided once.
#[test]
fn an_effect_waits_while_a_stop_of_its_requester_settles() {
    let mut s = FlagStore::memory().unwrap();
    ledger(
        &mut s,
        &[
            ("req-1:progress:1", EventKind::Progress),
            ("req-1:completed:o-2", EventKind::Completed),
        ],
    );
    s.admit_effect("req-1:progress:1", Engine::Gateway, 3)
        .unwrap();
    assert_eq!(
        s.deliver("req-1:progress:1", Engine::Gateway, "instr-1", 4)
            .unwrap(),
        "instr-1"
    );
    let stop = daimon_engine_flag::WithdrawalIntent {
        id: "stop:100:7:5".into(),
        requester: alpha(),
        obligation: None,
        epoch: 5,
    };
    s.intend_withdrawal(&stop, 5).unwrap();
    assert_eq!(
        s.admit_effect("req-1:progress:1", Engine::Gateway, 6)
            .unwrap(),
        EffectAdmission::Delivered("instr-1".into()),
        "an existing receipt first"
    );
    let ev = "req-1:completed:o-2";
    assert!(
        s.admit_effect(ev, Engine::New, 6).is_err(),
        "only the owner decides"
    );
    assert_eq!(
        s.admit_effect(ev, Engine::Gateway, 6).unwrap(),
        EffectAdmission::Settling
    );
    assert_eq!(
        s.obligation_events(&alpha()).unwrap()[1].receipt,
        None,
        "still pending"
    );
    // The stop settles: withdrawn first, so the event is suppressed.
    s.withdraw_intended(&stop.id, 7).unwrap();
    s.resolve_withdrawal(&stop.id, 8).unwrap();
    assert_eq!(
        s.admit_effect(ev, Engine::Gateway, 9).unwrap(),
        EffectAdmission::Withdrawn
    );
}

/// Review round 3 (#1580): an event admitted before a stop, with no receipt
/// yet, while the stop's intent is open and its withdrawal already written:
/// it is neither offered nor admitted again until the stop settles; then
/// the durable order (admitted first) stands.
#[test]
fn an_admitted_event_waits_while_its_stop_settles_after_the_withdrawal() {
    let mut s = FlagStore::memory().unwrap();
    ledger(&mut s, &[("req-1:progress:1", EventKind::Progress)]);
    let ev = "req-1:progress:1";
    assert_eq!(
        s.admit_effect(ev, Engine::Gateway, 3).unwrap(),
        EffectAdmission::Admitted
    );
    let stop = daimon_engine_flag::WithdrawalIntent {
        id: "stop:100:7:4".into(),
        requester: alpha(),
        obligation: None,
        epoch: 4,
    };
    s.intend_withdrawal(&stop, 4).unwrap();
    assert_eq!(
        s.withdraw_intended(&stop.id, 5).unwrap(),
        vec!["req-1".to_string()]
    );
    assert!(
        s.pending_events(Engine::Gateway).unwrap().is_empty(),
        "held back"
    );
    assert_eq!(
        s.admit_effect(ev, Engine::Gateway, 6).unwrap(),
        EffectAdmission::Settling
    );
    s.resolve_withdrawal(&stop.id, 7).unwrap();
    assert_eq!(s.pending_events(Engine::Gateway).unwrap().len(), 1);
    assert_eq!(
        s.admit_effect(ev, Engine::Gateway, 8).unwrap(),
        EffectAdmission::Admitted
    );
}

/// #1694: a request's content is bound once. Another text, human original or
/// visibility under the same id is a conflict and changes nothing.
#[test]
fn a_request_keeps_the_content_it_was_bound_to() {
    let mut s = FlagStore::memory().unwrap();
    let parent = json!({"instruction": "h1", "human": "100", "channel": "telegram:1"});
    let content = request_content("Check it.", &parent, true);
    assert!(matches!(
        s.bind_request("req-1", &content),
        Err(FlagError::ObligationConflict(_))
    ));
    s.register_obligation(&obligation(), 1).unwrap();
    assert_eq!(s.bound_request("req-1").unwrap(), None);
    s.bind_request("req-1", &content).unwrap();
    s.bind_request("req-1", &content).unwrap();
    for other in [
        request_content("Delete it.", &parent, true),
        request_content("Check it.", &json!({"instruction": "h2"}), true),
        request_content("Check it.", &parent, false),
    ] {
        assert!(matches!(
            s.bind_request("req-1", &other),
            Err(FlagError::ObligationConflict(_))
        ));
    }
    s.register_obligation(&obligation(), 2).unwrap();
    assert_eq!(s.bound_request("req-1").unwrap(), Some(content));
}

/// #1694: the requester reads back what it was given and nothing else: not
/// an undecided event, one suppressed by its Stop, or another's. One admitted
/// before the Stop stays.
#[test]
fn only_admitted_events_are_the_requesters_to_read() {
    let mut s = FlagStore::memory().unwrap();
    s.register_obligation(&obligation(), 1).unwrap();
    let read = |s: &FlagStore, who: &ConversationKey| -> Vec<String> {
        let events = s.admitted_events(who, "req-1").unwrap();
        events.into_iter().map(|e| e.event_id).collect()
    };
    for (n, id) in ["before", "after"].into_iter().enumerate() {
        let body = json!({"text": id});
        s.emit(
            "req-1",
            id,
            EventKind::FinalUnconfirmed,
            &body,
            Engine::New,
            2 + n as u64,
        )
        .unwrap();
    }
    assert!(read(&s, &alpha()).is_empty(), "undecided");
    let admitted = s.admit_effect("before", Engine::Gateway, 4).unwrap();
    assert_eq!(admitted, EffectAdmission::Admitted);
    s.withdraw(&alpha(), None, 5).unwrap();
    assert_eq!(read(&s, &alpha()), ["before"]);
    let late = s.admit_effect("after", Engine::Gateway, 6).unwrap();
    assert_eq!(late, EffectAdmission::Withdrawn);
    s.deliver("after", Engine::Gateway, "suppressed:request withdrawn", 7)
        .unwrap();
    s.deliver("before", Engine::Gateway, "instr-9", 8).unwrap();
    assert_eq!(read(&s, &alpha()), ["before"]);
    assert!(read(&s, &ConversationKey::topic(100, 8)).is_empty());
}
