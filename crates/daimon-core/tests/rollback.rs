//! A rollback to the previous release reads the store (#1822 review): the
//! binary of the releases before #1822 must open a store this core
//! wrote at every step of a renewal: after a warning, with a handover turn
//! pending, after the renewal, and after the next message was admitted.
//!
//! A previous release's reader is its schema: the JSON schema of every
//! stored document and the event kinds of its outbox, generated there
//! (`fixtures/release-<rev>-store.json`: 613a0115, before #1810 and #1822,
//! and c9ec6138, #1810 merged). A document it cannot read (an
//! unknown variant, a missing or mistyped field) fails here.
//!
//! The previous release's behaviour is checked too (review r2 of #1838):
//! the handover turn is stored under a document kind that release does not
//! read, so a running handover it finds after a crash is not its turn (it
//! neither recovers nor publishes what the handover wrote), and a finished
//! one does not cut its goal history. With `ROLLBACK_SNAPSHOTS=DIR` the
//! cases below leave their stores there, each with what the previous
//! release must do with it; `scripts/rollback_previous_release.sh` runs
//! that release's own core on them (`tests/rollback/previous_release.rs`).

mod common;

use std::path::Path;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, CONTRACT_VERSION, Descriptor, HealthReport, IdentityCheck, RecoveredTurn, Request,
};
use daimon_core::engine::{RenewalPolicy, RenewalThresholds};
use daimon_core::ids::{SessionId, Timestamp, TurnId};
use daimon_core::model::{InterruptCause, RefusalReason, ResultPart, TurnResult};
use daimon_core::{CoreConfig, Store};
use serde_json::{Value, json};

/// The readers of the releases a rollback may go back to: the one before
/// #1810 and #1822, and the one with #1810 merged, before #1822.
fn releases() -> [Value; 2] {
    [
        serde_json::from_str(include_str!("fixtures/release-613a0115-store.json")).unwrap(),
        serde_json::from_str(include_str!("fixtures/release-c9ec6138-store.json")).unwrap(),
    ]
}

/// Every stored document and outbox event, read as each previous release
/// reads them; what one cannot read, with why.
fn unreadable(path: &Path) -> Vec<String> {
    releases()
        .iter()
        .flat_map(|previous| {
            let release = previous["release"].as_str().unwrap_or_default().to_string();
            unreadable_by(previous, path)
                .into_iter()
                .map(move |why| format!("{release}: {why}"))
        })
        .collect()
}

fn unreadable_by(previous: &Value, path: &Path) -> Vec<String> {
    let db = rusqlite::Connection::open(path).unwrap();
    let mut out = Vec::new();
    let mut docs = db.prepare("SELECT kind, id, body FROM docs").unwrap();
    let rows: Vec<(String, String, String)> = docs
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for (kind, id, body) in rows {
        let mut v: Value = serde_json::from_str(&body).unwrap();
        if kind == "binding" {
            v = v["value"].take();
        }
        let Some(schema) = previous["docs"].get(&kind) else {
            continue;
        };
        if let Err(why) = check(schema, schema, &v, "") {
            out.push(format!("{kind} {id}: {why}"));
        }
    }
    let known: Vec<&str> = previous["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut events = db.prepare("SELECT seq, body FROM outbox").unwrap();
    let rows: Vec<(i64, String)> = events
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for (seq, body) in rows {
        let v: Value = serde_json::from_str(&body).unwrap();
        let kind = v["kind"]["event"].as_str().unwrap_or_default();
        if !v["at"].is_u64() || !known.contains(&kind) {
            out.push(format!("event {seq}: {kind} is not a kind it knows"));
        }
    }
    out
}

/// The JSON schema keywords schemars writes for serde types, as serde reads
/// them: fields it does not know are ignored unless the schema says
/// `additionalProperties: false` (`deny_unknown_fields`).
fn check(root: &Value, schema: &Value, v: &Value, at: &str) -> Result<(), String> {
    if let Some(r) = schema.get("$ref").and_then(Value::as_str) {
        let name = r.trim_start_matches("#/$defs/");
        return check(root, &root["$defs"][name], v, at);
    }
    if schema == &Value::Bool(true) {
        return Ok(());
    }
    if let Some(c) = schema.get("const")
        && c != v
    {
        return Err(format!("{at}: {v} is not {c}"));
    }
    if let Some(e) = schema.get("enum").and_then(Value::as_array)
        && !e.contains(v)
    {
        return Err(format!("{at}: {v} is none of {e:?}"));
    }
    if let Some(types) = schema.get("type") {
        let types: Vec<&str> = match types {
            Value::String(t) => vec![t.as_str()],
            Value::Array(ts) => ts.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        let fits = types.iter().any(|t| match *t {
            "null" => v.is_null(),
            "boolean" => v.is_boolean(),
            "string" => v.is_string(),
            "integer" => v.is_i64() || v.is_u64(),
            "number" => v.is_number(),
            "array" => v.is_array(),
            "object" => v.is_object(),
            _ => false,
        });
        if !fits {
            return Err(format!("{at}: {v} is not of type {types:?}"));
        }
    }
    if let Some(all) = schema.get("allOf").and_then(Value::as_array) {
        for s in all {
            check(root, s, v, at)?;
        }
    }
    if let Some(any) = schema.get("anyOf").and_then(Value::as_array)
        && !any.iter().any(|s| check(root, s, v, at).is_ok())
    {
        return Err(format!("{at}: {v} fits no variant"));
    }
    if let Some(one) = schema.get("oneOf").and_then(Value::as_array) {
        let fit: Vec<_> = one.iter().map(|s| check(root, s, v, at)).collect();
        if fit.iter().filter(|r| r.is_ok()).count() != 1 {
            let why: Vec<String> = fit.into_iter().filter_map(Result::err).collect();
            return Err(format!("{at}: {v} fits not exactly one variant: {why:?}"));
        }
    }
    if let Some(o) = v.as_object() {
        let props = schema.get("properties").and_then(Value::as_object);
        for name in schema
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !o.contains_key(name) {
                return Err(format!("{at}: no field {name}"));
            }
        }
        for (k, x) in o {
            match props.and_then(|p| p.get(k)) {
                Some(s) => check(root, s, x, &format!("{at}.{k}"))?,
                None => match schema.get("additionalProperties") {
                    Some(Value::Bool(false)) => {
                        return Err(format!("{at}: unknown field {k}"));
                    }
                    Some(s @ Value::Object(_)) => check(root, s, x, &format!("{at}.{k}"))?,
                    _ => {}
                },
            }
        }
    }
    if let Some(a) = v.as_array() {
        if let Some(prefix) = schema.get("prefixItems").and_then(Value::as_array) {
            if a.len() != prefix.len() {
                return Err(format!("{at}: {} items, not {}", a.len(), prefix.len()));
            }
            for (i, (s, x)) in prefix.iter().zip(a).enumerate() {
                check(root, s, x, &format!("{at}[{i}]"))?;
            }
        } else if let Some(items) = schema.get("items") {
            for (i, x) in a.iter().enumerate() {
                check(root, items, x, &format!("{at}[{i}]"))?;
            }
        }
    }
    Ok(())
}

fn quick() -> CoreConfig {
    CoreConfig {
        renewal: RenewalPolicy {
            default: RenewalThresholds {
                min_turns: 1,
                ..RenewalThresholds::default()
            },
            ..RenewalPolicy::default()
        },
        ..config()
    }
}

fn session(s: &Sim) -> SessionId {
    s.obs().conversations[0].session.clone().unwrap()
}

/// Checks one step. With `ROLLBACK_SNAPSHOTS=DIR` it also keeps a copy of
/// the store there, for the previous release's binary itself to open.
fn readable(path: &Path, step: &str) {
    if let Ok(dir) = std::env::var("ROLLBACK_SNAPSHOTS") {
        let n = std::fs::read_dir(&dir).map_or(0, Iterator::count);
        let to = Path::new(&dir).join(format!("{n:02}-{}.db", step.replace(' ', "-")));
        let db = rusqlite::Connection::open(path).unwrap();
        db.execute("VACUUM INTO ?1", [to.to_string_lossy()])
            .unwrap();
    }
    handovers_hidden(path);
    let bad = unreadable(path);
    assert!(
        bad.is_empty(),
        "{step}: the previous release cannot read {bad:#?}"
    );
}

/// The check itself refuses what the previous release cannot read: a turn
/// of a kind it does not know.
#[test]
fn the_previous_reader_refuses_an_unknown_turn_kind() {
    let releases = releases();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "hello");
    s.serve(&sid, "hi");
    drop(s);
    let db = rusqlite::Connection::open(&path).unwrap();
    let body: String = db
        .query_row("SELECT body FROM docs WHERE kind = 'turn'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let mut v: Value = serde_json::from_str(&body).unwrap();
    for previous in &releases {
        let schema = &previous["docs"]["turn"];
        assert_eq!(check(schema, schema, &v, ""), Ok(()));
    }
    v["kind"]["kind"] = "handover".into();
    for previous in &releases {
        let schema = &previous["docs"]["turn"];
        assert!(check(schema, schema, &v, "").is_err());
    }
}

/// Every step of a renewal leaves a store the previous release reads:
/// a warning, the thread's refusals, a pending handover turn, the renewal,
/// the next message in the new session, and a stalled policy.
#[test]
fn every_step_of_a_renewal_leaves_a_store_the_previous_release_reads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(quick(), Store::open(&path).unwrap(), caps());
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    readable(&path, "before");
    // Warned.
    s.event(&old, AdapterEvent::Compacted { turn: None });
    s.event(&old, AdapterEvent::Compacted { turn: None });
    s.event(
        &old,
        AdapterEvent::Health {
            health: HealthReport {
                context_tokens: Some(950),
                context_window: Some(1000),
                replay_bytes: Some(1 << 20),
                ..HealthReport::default()
            },
        },
    );
    readable(&path, "warned");
    s.say("c1", "next");
    let (turn, _) = s.take_prepare(&old).unwrap();
    readable(&path, "the warning in a prepared turn");
    s.event(&old, AdapterEvent::Prepared { turn: turn.clone() });
    let _ = s.take_request(&old, |r| matches!(r, Request::Commit { .. }));
    s.event(
        &old,
        AdapterEvent::Health {
            health: HealthReport {
                refused_content: Some(true),
                ..HealthReport::default()
            },
        },
    );
    s.outcome(
        &old,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Unavailable,
            reset: None,
        },
    );
    readable(&path, "a content refusal");
    let t = s.t();
    s.core.postpone_renewal(t, &c("c1"), human()).unwrap();
    s.drain();
    readable(&path, "postponed");
    let t = s.t();
    s.core
        .request_renewal(t, &c("c1"), human(), "asked")
        .unwrap();
    s.drain();
    readable(&path, "due");
    let (hturn, inputs) = s.take_prepare(&old).expect("the handover turn");
    assert!(inputs[0].text.starts_with("[Session renewal]"));
    readable(&path, "a handover turn preparing");
    s.event(
        &old,
        AdapterEvent::Prepared {
            turn: hturn.clone(),
        },
    );
    let _ = s.take_request(&old, |r| matches!(r, Request::Commit { .. }));
    readable(&path, "a handover turn running");
    s.complete(&old, &hturn, "my handover");
    let new = session(&s);
    assert_ne!(new, old);
    readable(&path, "renewed");
    s.boot(&new);
    s.say("c1", "admitted after the renewal");
    readable(&path, "the next message admitted");
    s.serve(&new, "ok");
    readable(&path, "served in the new session");
}

/// The private text a handover wrote, which nobody may read.
const SENTINEL: &str = "SENTINEL-PRIVATE-HANDOVER";

/// The stored turns: (kind, id, handover mark).
fn stored_turns(path: &Path) -> Vec<(String, String, bool)> {
    let db = rusqlite::Connection::open(path).unwrap();
    let mut q = db
        .prepare("SELECT kind, id, body FROM docs WHERE kind IN ('turn', 'handover_turn')")
        .unwrap();
    q.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get(1)?, r.get::<_, String>(2)?))
    })
    .unwrap()
    .map(Result::unwrap)
    .map(|(k, id, body)| {
        let v: Value = serde_json::from_str(&body).unwrap();
        (k, id, v["handover"] == true)
    })
    .collect()
}

/// No document of the kind the previous release reads as a turn is a
/// handover; every handover turn is under its own kind.
fn handovers_hidden(path: &Path) -> Vec<String> {
    let turns = stored_turns(path);
    assert!(
        turns.iter().all(|(k, _, h)| (k == "handover_turn") == *h),
        "a handover stored as a turn the previous release reads: {turns:?}"
    );
    turns
        .into_iter()
        .filter(|(k, _, _)| k == "handover_turn")
        .map(|(_, id, _)| id)
        .collect()
}

/// With `ROLLBACK_SNAPSHOTS=DIR`, keeps the store as `DIR/<name>.db` with
/// what the previous release must do with it in `DIR/<name>.json`.
fn keep_case(path: &Path, name: &str, case: &Value) {
    let Ok(dir) = std::env::var("ROLLBACK_SNAPSHOTS") else {
        return;
    };
    let to = Path::new(&dir).join(format!("{name}.db"));
    let _ = std::fs::remove_file(&to);
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute("VACUUM INTO ?1", [to.to_string_lossy()])
        .unwrap();
    std::fs::write(
        Path::new(&dir).join(format!("{name}.json")),
        serde_json::to_vec_pretty(case).unwrap(),
    )
    .unwrap();
}

fn text(t: &str) -> TurnResult {
    TurnResult::Completed {
        parts: vec![ResultPart {
            text: t.into(),
            audience: None,
        }],
        files: Vec::new(),
    }
}

/// The worker of a session opens with what its journal recovered.
fn boot_with(s: &mut Sim, sid: &SessionId, recovered: Vec<RecoveredTurn>) {
    s.event(
        sid,
        AdapterEvent::Descriptor {
            descriptor: Descriptor {
                contract: CONTRACT_VERSION,
                harness: "alpha".into(),
                version: s.version.clone(),
                profile: "sim".into(),
                capabilities: caps(),
            },
        },
    );
    assert!(s.take_open(sid), "the session opens");
    s.event(
        sid,
        AdapterEvent::Opened {
            native_session: format!("native-{sid}"),
            identity: IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            recovered,
        },
    );
}

/// Every delivery the core made, as text, to look for the handover in.
fn delivered(s: &Sim) -> String {
    serde_json::to_string(&s.obs().deliveries).unwrap()
}

/// Review r2 of #1838, case 1: a running handover turn, the core gone
/// before it committed the outcome the kit journaled. The previous release
/// does not see that turn (its kind is not one it reads); this core
/// recovers it as the handover, delivered to nobody.
#[test]
fn a_running_handover_is_not_a_turn_of_the_previous_release() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(quick(), Store::open(&path).unwrap(), caps());
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    let t = s.t();
    s.core
        .request_renewal(t, &c("c1"), human(), "asked")
        .unwrap();
    s.drain();
    let (hturn, _) = s.take_prepare(&old).expect("the handover turn");
    s.event(
        &old,
        AdapterEvent::Prepared {
            turn: hturn.clone(),
        },
    );
    let _ = s.take_request(&old, |r| matches!(r, Request::Commit { .. }));
    readable(&path, "a handover turn running");
    assert_eq!(handovers_hidden(&path), vec![hturn.0.clone()]);
    let now = s.now + 10;
    keep_case(
        &path,
        "handover-running",
        &json!({"case": "handover-running", "conversation": "c1", "session": old,
                "turn": hturn, "sentinel": SENTINEL, "now": now}),
    );
    drop(s);
    // This core after the crash: the journaled outcome is the handover.
    let mut s = Sim::reopen(&path, quick(), caps(), now);
    boot_with(
        &mut s,
        &old,
        vec![RecoveredTurn {
            turn: hturn.clone(),
            attempts: Vec::new(),
            outcome: Some(text(SENTINEL)),
            stopped_early: None,
            given: None,
        }],
    );
    s.advance(1_000);
    assert!(
        !delivered(&s).contains(SENTINEL),
        "the handover was published"
    );
    let new = session(&s);
    assert_ne!(new, old, "renewed from the recovered handover");
    s.boot(&new);
    let seed = s.seeds.last().and_then(|(_, seed)| seed.clone());
    assert!(seed.unwrap_or_default().contains(SENTINEL));
    assert!(!delivered(&s).contains(SENTINEL));
}

fn goal_config() -> CoreConfig {
    CoreConfig {
        automatic_limit: 3,
        human_goal_limit: 3,
        ..quick()
    }
}

/// A goal's step whose outcome waits (`probe`), then a finished renewal: the
/// goal fixture of `tests/renewal.rs`.
fn goal_after_renewal(path: &Path, probe: TurnResult) -> (Sim, SessionId) {
    let mut s = Sim::with(goal_config(), Store::open(path).unwrap(), caps());
    let old = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&old, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "write".into(), human())
        .unwrap();
    s.drain();
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(path, goal_config(), caps(), now);
    s.boot(&old);
    let (turn, _) = s.take_prepare(&old).expect("the core resumes the goal");
    s.event(&old, AdapterEvent::Prepared { turn: turn.clone() });
    let _ = s.take_request(&old, |r| matches!(r, Request::Commit { .. }));
    for _ in 0..3 {
        s.event(&old, AdapterEvent::Compacted { turn: None });
    }
    let uncertain = probe == TurnResult::Uncertain;
    s.outcome(&old, &turn, probe);
    if uncertain {
        s.exit(&old);
        s.boot(&old);
    }
    let (hturn, inputs) = s.start(&old);
    assert!(inputs[0].text.starts_with("[Session renewal]"));
    s.complete(&old, &hturn, SENTINEL);
    let new = session(&s);
    assert_ne!(new, old);
    s.boot(&new);
    assert_eq!(handovers_hidden(path), vec![hturn.0.clone()]);
    (s, new)
}

/// Review r2 of #1838, case 2: the three goal probes, after a finished
/// handover. Each still waits in this core, and its store keeps the
/// previous release waiting too (no turn of its history is the handover).
#[test]
fn goal_waits_hold_across_a_finished_handover_and_a_rollback() {
    let reset = 1_000 + 3_600_000 * 4;
    let probes = [
        ("goal-uncertain", TurnResult::Uncertain, None),
        (
            "goal-reconciliation",
            TurnResult::Interrupted {
                cause: InterruptCause::QuotaAfterWork { observed_spend: 5 },
                parts: Vec::new(),
            },
            None,
        ),
        (
            "goal-quota-reset",
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Quota,
                reset: Some(Timestamp(reset)),
            },
            Some(reset),
        ),
    ];
    for (name, probe, reset) in probes {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (mut s, new) = goal_after_renewal(&path, probe);
        readable(&path, name);
        let now = s.now + 10;
        keep_case(
            &path,
            name,
            &json!({"case": "goal-wait", "conversation": "c1", "session": new,
                    "sentinel": SENTINEL, "reset": reset, "now": now}),
        );
        s.advance(5_000);
        assert!(s.take_prepare(&new).is_none(), "{name}: a goal step ran");
        assert!(!delivered(&s).contains(SENTINEL), "{name}: published");
        drop(s);
        let mut s = Sim::reopen(&path, goal_config(), caps(), now);
        s.boot(&new);
        s.advance(5_000);
        assert!(
            s.take_prepare(&new).is_none(),
            "{name}: ran after a restart"
        );
        if let Some(reset) = reset {
            let wait = reset.saturating_sub(s.now) + 1;
            s.advance(wait);
            assert!(s.take_prepare(&new).is_some(), "{name}: not at the reset");
        }
    }
}

/// A turn of the previous release's kind stays one of this core: a store
/// whose turns are all `turn` documents loads as before.
#[test]
fn ordinary_turns_keep_their_kind() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "hello");
    let turn: TurnId = s.serve(&sid, "hi");
    let turns = stored_turns(&path);
    assert_eq!(turns, vec![("turn".to_string(), turn.0.clone(), false)]);
}

/// Review r3 of #1838: a message held for its human after the provider's
/// refusals. It is stored `unanswered` (its last turn had nothing for it)
/// with a mark the previous release ignores: there it is neither sent again
/// nor waited for, and its human can resolve it (dismiss, or send again).
#[test]
fn a_held_message_is_one_the_previous_release_can_resolve() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(quick(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&sid, "first answer");
    let a = s.say("c1", "the same words");
    for _ in 0..daimon_core::engine::CONTENT_REFUSALS {
        s.advance(60_000);
        let (turn, _) = s.take_prepare(&sid).expect("A");
        s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
        let _ = s.take_request(&sid, |r| matches!(r, Request::Commit { .. }));
        s.event(
            &sid,
            AdapterEvent::Health {
                health: HealthReport {
                    refused_content: Some(true),
                    ..HealthReport::default()
                },
            },
        );
        s.outcome(
            &sid,
            &turn,
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Unavailable,
                reset: None,
            },
        );
    }
    let o = s.original(&a);
    assert!(o.held && o.outcome == "unanswered", "{o:?}");
    readable(&path, "a held message");
    let now = s.now + 10;
    keep_case(
        &path,
        "held-message",
        &json!({"case": "held", "name": "held-message", "conversation": "c1", "session": sid,
                "original": a, "text": "the same words", "now": now}),
    );
    drop(s);
    // This core after a restart: still held, never sent by itself.
    let mut s = Sim::reopen(&path, quick(), caps(), now);
    s.boot(&sid);
    s.advance(24 * 3_600_000);
    assert!(s.take_prepare(&sid).is_none(), "sent by itself");
    assert!(s.original(&a).held);
    // Review r4 of #1838: after a compaction and the human's next message,
    // the next prompt quotes nothing of it (in its continuity block either).
    s.event(&sid, AdapterEvent::Compacted { turn: None });
    s.say("c1", "an unrelated follow-up");
    let prepare = s
        .sent
        .iter()
        .find(|(at, r)| at == &sid && matches!(r, Request::Prepare { .. }))
        .map(|(_, r)| serde_json::to_string(r).unwrap())
        .expect("the follow-up's prompt");
    assert!(prepare.contains("an unrelated follow-up"), "{prepare}");
    assert!(
        prepare.contains("\"continuity\""),
        "no continuity block: {prepare}"
    );
    assert_eq!(prepare.matches("the same words").count(), 0, "{prepare}");
}
