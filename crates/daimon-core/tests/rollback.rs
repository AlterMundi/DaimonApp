//! A rollback to the previous release reads the store (#1822 review): the
//! binary of the release before #1810 and #1822 must open a store this core
//! wrote at every step of a renewal: after a warning, with a handover turn
//! pending, after the renewal, and after the next message was admitted.
//!
//! The previous release's reader is its schema: the JSON schema of every
//! stored document and the event kinds of its outbox, generated there
//! (`fixtures/previous-release-store.json`). A document it cannot read (an
//! unknown variant, a missing or mistyped field) fails here.

mod common;

use std::path::Path;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{AdapterEvent, HealthReport, Request};
use daimon_core::engine::{RenewalPolicy, RenewalThresholds};
use daimon_core::ids::SessionId;
use daimon_core::model::{RefusalReason, TurnResult};
use daimon_core::{CoreConfig, Store};
use serde_json::Value;

fn previous() -> Value {
    serde_json::from_str(include_str!("fixtures/previous-release-store.json")).unwrap()
}

/// Every stored document and outbox event, read as the previous release
/// reads them; what it cannot read, with why.
fn unreadable(path: &Path) -> Vec<String> {
    let previous = previous();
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
    let schema = &previous()["docs"]["turn"];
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
    assert_eq!(check(schema, schema, &v, ""), Ok(()));
    v["kind"]["kind"] = "handover".into();
    assert!(check(schema, schema, &v, "").is_err());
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
