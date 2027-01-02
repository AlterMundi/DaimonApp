use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use daimon_core::ids::{ConversationId, Timestamp};
use serde_json::json;

use super::{held_words, text};
use crate::settings::{Choice, Chosen};
use crate::{Config, EntryLauncher, Reports};

fn config(dir: &std::path::Path) -> Config {
    serde_json::from_value(json!({
        "dir": dir,
        "adapter": {"program": "a", "profile": "p", "args": [
            "--option", "model=family:one", "--option", "effort=medium",
            "--option", "account-pool=/p"
        ]},
        "adapters": {"other": {"program": "b", "profile": "p"}},
        "conversation": {"id": "100:1", "name": "Topic", "harness": "h"},
        "flag_store": "/f", "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
        "ready_file": "/r", "human": "100", "being": "b", "embodiment": "e"
    }))
    .unwrap_or_else(|e| panic!("{e}"))
}

fn started(config: &Config, harness: &str) -> Reports {
    let mut launcher = EntryLauncher::of(config, &Arc::default()).unwrap_or_else(|e| panic!("{e}"));
    let since = SystemTime::now() - Duration::from_secs(5);
    launcher.running = Arc::new(Mutex::new(Some((harness.into(), since))));
    launcher.reports()
}

/// What a person reads: what the harness really runs with once its adapter
/// said it, what is configured before, and the conversation's state.
#[test]
fn the_status_says_what_runs_and_what_waits() {
    let root = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let c = config(root.path());
    let store = daimon_core::store::Store::memory().unwrap_or_else(|e| panic!("{e}"));
    let mut core = daimon_core::Core::open(store, crate::core_config(&c), Timestamp(1_000))
        .unwrap_or_else(|e| panic!("{e}"));
    crate::prepare(&mut core, &c, None).unwrap_or_else(|e| panic!("{e}"));
    let conv = ConversationId::new("100:1");
    let mut chosen = Chosen::default();
    let has = |text: &str, line: &str| text.lines().any(|l| l == line);

    // Nothing ran yet: the configuration, and no seat.
    let reports = started(&c, "h");
    let told = text(&core, Timestamp(2_000), &c, &reports, &chosen);
    for line in [
        "Status of Topic (new engine)",
        "Harness: h",
        "Model: family:one",
        "Effort: medium",
        "Seat: none taken since its worker started",
        "Usage: the harness has told none",
        "State: at rest",
        "Goal: none",
    ] {
        assert!(has(&told, line), "{line}\n{told}");
    }
    assert!(!told.contains("Messages waiting"), "{told}");

    // What is asked about a project waits beside it.
    let of = |core: &mut daimon_core::Core, request: &str| {
        core.receive_about(
            Timestamp(1_500),
            daimon_core::engine::Incoming {
                conversation: conv.clone(),
                author: daimon_core::model::Author::Session {
                    id: "100:2".into(),
                    name: None,
                    request: request.into(),
                    parent: None,
                    depth: 0,
                    arbiter: false,
                    words: None,
                },
                surface: daimon_core::model::Surface::Internal,
                kind: daimon_core::model::InputKind::Text,
                text: "Is it right?".into(),
                attachments: Vec::new(),
                return_address: daimon_core::model::ReturnAddress {
                    surface: daimon_core::model::Surface::Internal,
                    conversation: "100:2".into(),
                    message: None,
                },
                audience: daimon_core::model::Audience::Everyone,
                dedup: Some(format!("instruction:{request}")),
                envelope: None,
                wake: daimon_core::model::WakeClass::Evidence,
            },
            Some("alpha".into()),
        )
        .unwrap_or_else(|e| panic!("{e}"));
    };
    of(&mut core, "r1");
    of(&mut core, "r2");
    let told = text(&core, Timestamp(2_000), &c, &reports, &chosen);
    assert!(has(&told, "Project alpha: 2 waiting"), "{told}");

    // What the adapter reported, only of the harness it runs.
    let state = root.path().join("adapter");
    std::fs::create_dir_all(&state).unwrap_or_else(|e| panic!("{e}"));
    let write = |name: &str, body: serde_json::Value| {
        std::fs::write(state.join(name), body.to_string()).unwrap_or_else(|e| panic!("{e}"));
    };
    write(
        "model.json",
        json!({"harness": "h", "model": "one-2", "effort": "high"}),
    );
    write("seat.json", json!({"harness": "h", "slot": "seat-3"}));
    let told = text(&core, Timestamp(2_000), &c, &reports, &chosen);
    for line in ["Model: one-2", "Effort: high", "Seat: seat-3"] {
        assert!(has(&told, line), "{line}\n{told}");
    }
    assert!(has(&told, "Context: the harness has told none"), "{told}");
    write(
        "context.json",
        json!({"harness": "h", "used": 50_001, "window": 200_000}),
    );
    let offers = |version: &str| {
        json!({"harness": "h", "version": version, "qualified": "2",
               "models": ["big", "small"], "commands": ["compact", "context"]})
    };
    write("harness.json", offers("2"));
    let told = text(&core, Timestamp(2_000), &c, &reports, &chosen);
    for line in [
        "Context: 26% used (50001 of 200000 tokens)",
        "Models it offers: big, small",
        "The harness's own commands (2, not run from here): compact, context",
    ] {
        assert!(has(&told, line), "{line}\n{told}");
    }
    assert!(!told.contains("Harness version"), "{told}");
    write("harness.json", offers("3"));
    let told = text(&core, Timestamp(2_000), &c, &reports, &chosen);
    let line = "Harness version: 3, not the qualified one (2)";
    assert!(has(&told, line), "{told}");
    let place = |more: serde_json::Value| {
        let mut r = json!({"harness": "h", "version": "h 3", "appendix": "h-2", "exact": true,
                           "why": null, "outcome": "accepted"});
        for (k, v) in more.as_object().into_iter().flatten() {
            r[k] = v.clone();
        }
        write("identity-placement.json", r);
        text(&core, Timestamp(2_000), &c, &reports, &chosen)
    };
    assert!(!place(json!({})).contains("Identity:"));
    for (more, line) in [
        (
            json!({"exact": false}),
            "Identity: first, with the operating text h-2: there is none reviewed for h 3",
        ),
        (
            json!({"appendix": null, "exact": null, "why": "no h appendix"}),
            "Identity: after the harness's own text, not before it. Reason: no h appendix",
        ),
        (
            json!({"outcome": "failed"}),
            "Identity: the harness did not take the start that carried it",
        ),
    ] {
        let told = place(more);
        assert!(has(&told, line), "{line}\n{told}");
    }
    write(
        "mcp-servers.json",
        json!({"harness": "h", "body": {"state": "unverified", "reason": "no socket"},
               "servers": [{"name": "notes", "connected": false}, {"name": "drive", "connected": true}]}),
    );
    let told = text(&core, Timestamp(2_000), &c, &reports, &chosen);
    assert!(has(&told, "MCP servers not connected: notes"), "{told}");
    assert!(told.contains("Matrix body: not verified") && told.contains("no socket"));
    let told = text(&core, Timestamp(2_000), &c, &started(&c, "other"), &chosen);
    assert!(has(&told, "Model: family:one"), "another's report: {told}");

    // What the person chose for this harness, and the name they gave.
    chosen.name = Some("Plan B".into());
    let model = Some("two".to_string());
    chosen.harnesses.insert(
        "h".into(),
        Choice {
            model,
            effort: None,
        },
    );
    let told = text(&core, Timestamp(2_000), &c, &reports, &chosen);
    for line in [
        "Status of Plan B (new engine)",
        "Model: two (chosen; the last turn: one-2)",
        "Effort: high",
    ] {
        assert!(has(&told, line), "{line}\n{told}");
    }

    // The limits: the one that started again says nothing, an old reading its age.
    let window = |minutes: u64, used: Option<f64>, resets_at: u64, seen_at: u64| json!({"minutes": minutes, "used_percent": used, "resets_at": resets_at, "seen_at": seen_at});
    let now = Timestamp(1_796_000_000_000);
    let windows = json!([
        window(60, Some(5.0), 1_796_000_000, 1_795_999_990),
        window(300, Some(90.5), 1_796_003_600, 1_795_999_990),
        window(1_440, None, 1_796_003_600, 1_795_999_990),
        window(10_080, Some(120.0), 1_796_090_000, 1_795_999_100),
    ]);
    write("usage.json", json!({"harness": "h", "windows": windows}));
    let told = text(&core, now, &c, &reports, &chosen);
    let usage: Vec<&str> = told.lines().filter(|l| l.starts_with("Usage")).collect();
    assert_eq!(
        usage,
        [
            "Usage, 5-hour limit: 9% left, resets at 22:53 on 2026-11-29 (UTC-3)",
            "Usage, 1-day limit: how much is left was not told, resets at 22:53 on 2026-11-29 (UTC-3)",
            "Usage, weekly limit: 0% left, resets at 22:53 on 2026-11-30 (UTC-3) (seen 15 min ago)",
        ]
    );

    // A goal, and a Stop with a message waiting behind it.
    let person = crate::human(&c);
    core.human_goal(
        Timestamp(3_000),
        &conv,
        daimon_core::engine::HumanGoal::Set("ship it".into()),
        person.clone(),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let told = text(&core, Timestamp(3_000), &c, &reports, &chosen);
    assert!(has(&told, "Goal (active): ship it"), "{told}");
    core.stop(Timestamp(4_000), &conv, &person)
        .unwrap_or_else(|e| panic!("{e}"));
    let told = text(&core, Timestamp(4_000), &c, &reports, &chosen);
    assert!(
        has(&told, "Goal (paused): ship it") && told.contains("State: stop"),
        "{told}"
    );
}

/// #1922 review, 4: with the longest goal and a long wait the answer still
/// fits one Telegram message, in Telegram's units, and says what was cut.
#[test]
fn the_status_of_the_longest_goal_fits_a_message() {
    let root = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let c = config(root.path());
    let conv = ConversationId::new("100:1");
    // One UTF-16 unit, one byte; two units, four bytes; one unit, two bytes.
    for letter in ["a", "🐆", "ñ"] {
        let store = daimon_core::store::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let mut core = daimon_core::Core::open(store, crate::core_config(&c), Timestamp(1_000))
            .unwrap_or_else(|e| panic!("{e}"));
        crate::prepare(&mut core, &c, None).unwrap_or_else(|e| panic!("{e}"));
        let objective = letter.repeat(4_000);
        core.human_goal(
            Timestamp(3_000),
            &conv,
            daimon_core::engine::HumanGoal::Set(objective.clone()),
            crate::human(&c),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let reports = started(&c, "h");
        let told = text(&core, Timestamp(3_000), &c, &reports, &Chosen::default());
        assert!(told.encode_utf16().count() <= 4_096, "{letter}");
        assert!(told.contains("… [cut: /goal shows it whole]"), "{told}");
        assert!(told.contains(&letter.repeat(400)) && !told.contains(&objective));
        assert!(told.contains("Session: "), "what follows the goal: {told}");
        // `/goal` itself shows it whole, in messages that fit.
        let reply = crate::ingress::home(&c, Some(9));
        crate::ingress::apply_goal(
            &mut core,
            Timestamp(4_000),
            &c,
            &conv,
            daimon_core::engine::HumanGoal::Show,
            None,
            reply,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let parts: Vec<String> = core
            .observe()
            .deliveries
            .iter()
            .map(|d| d.text.clone())
            .collect();
        assert!(parts.iter().all(|t| t.encode_utf16().count() <= 4_096));
        assert!(parts.concat().contains(&objective), "{letter}");
    }
}

#[test]
fn both_holds_are_shown() {
    let nothing = "nothing is tried: the loop brake holds what waits";
    assert_eq!(
        held_words(Timestamp(0), Some(nothing), true),
        "held after failed turns since 1970-01-01T00:00:00Z, until your next message; nothing is tried: the loop brake holds what waits; the loop brake holds it too"
    );
    assert!(!held_words(Timestamp(0), Some("it tries"), false).contains("loop brake"));
}

#[test]
fn topic_snapshot_projects_goal_revision_model_effort_and_usage() {
    let root = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let c = config(root.path());
    let store = daimon_core::store::Store::memory().unwrap_or_else(|e| panic!("{e}"));
    let mut core = daimon_core::Core::open(store, crate::core_config(&c), Timestamp(1_000))
        .unwrap_or_else(|e| panic!("{e}"));
    crate::prepare(&mut core, &c, None).unwrap_or_else(|e| panic!("{e}"));
    let conv = ConversationId::new("100:1");
    let person = crate::human(&c);
    let reports = started(&c, "h");
    let state = root.path().join("adapter");
    std::fs::create_dir_all(&state).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(
        state.join("model.json"),
        json!({"harness": "h", "model": "one-2", "effort": "high"}).to_string(),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let now = Timestamp(1_796_000_000_000);
    std::fs::write(
        state.join("usage.json"),
        json!({"harness": "h", "windows": [
            {"minutes": 300, "used_percent": 20.0, "resets_at": 1_796_003_600, "seen_at": 1_795_999_990},
            {"minutes": 10_080, "used_percent": 35.5, "resets_at": 1_796_090_000, "seen_at": 1_795_999_990}
        ]})
        .to_string(),
    )
    .unwrap_or_else(|e| panic!("{e}"));

    core.human_goal(
        Timestamp(3_000),
        &conv,
        daimon_core::engine::HumanGoal::Set("ship it".into()),
        person.clone(),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let ts = core
        .topic_status(&conv)
        .unwrap_or_else(|| panic!("no topic"));
    let snap = super::topic_snapshot(&ts, now, &c, &reports, &Chosen::default());
    assert_eq!(snap["conversation"], "100:1");
    assert_eq!(snap["harness"], "h");
    assert_eq!(snap["model"], "one-2");
    assert_eq!(snap["effort"], "high");
    assert_eq!(snap["execution"], "idle");
    assert_eq!(snap["goal_state"], "active");
    assert_eq!(snap["goal_revision"], 1);
    assert_eq!(snap["tools_running"], false);
    assert_eq!(snap["waiting_for_human"], false);
    assert_eq!(snap["usage"]["session_available_percent"], 80.0);
    assert_eq!(snap["usage"]["session_seen_at"], 1_795_999_990);
    assert_eq!(snap["usage"]["weekly_available_percent"], 64.0);
    assert_eq!(snap["usage"]["weekly_seen_at"], 1_795_999_990);

    core.stop(Timestamp(4_000), &conv, &person)
        .unwrap_or_else(|e| panic!("{e}"));
    let ts_paused = core
        .topic_status(&conv)
        .unwrap_or_else(|| panic!("no topic"));
    let snap_paused = super::topic_snapshot(&ts_paused, now, &c, &reports, &Chosen::default());
    assert_eq!(snap_paused["goal_state"], "paused");
    assert_eq!(snap_paused["stopped"], true);
}

#[test]
fn topic_snapshot_projects_waiting_for_human_without_pending_text_and_clears_on_resolve() {
    use daimon_core::contract::{ControllerOp, ControllerReply};
    let root = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let c = config(root.path());
    let store = daimon_core::store::Store::memory().unwrap_or_else(|e| panic!("{e}"));
    let mut core = daimon_core::Core::open(store, crate::core_config(&c), Timestamp(1_000))
        .unwrap_or_else(|e| panic!("{e}"));
    crate::prepare(&mut core, &c, None).unwrap_or_else(|e| panic!("{e}"));
    let conv = ConversationId::new("100:1");
    let reports = started(&c, "h");
    let now = Timestamp(1_796_000_000_000);

    // Nothing open -> waiting_for_human is false.
    let ts0 = core
        .topic_status(&conv)
        .unwrap_or_else(|| panic!("no topic"));
    assert!(!ts0.waiting_for_human);
    let snap0 = super::topic_snapshot(&ts0, now, &c, &reports, &Chosen::default());
    assert_eq!(snap0["waiting_for_human"], false);

    // Open a pending item for the person (the exact one /pending lists).
    let token = core
        .controller_token(&conv)
        .unwrap_or_else(|| panic!("no controller token"));
    let secret_what = "approve-private-action";
    let secret_why = "private-details-must-not-leak";
    let reply = core
        .controller(
            Timestamp(5_000),
            &token,
            ControllerOp::ForPerson {
                what: secret_what.into(),
                why: secret_why.into(),
            },
        )
        .unwrap_or_else(|e| panic!("{e}"));
    let item_id = match reply {
        ControllerReply::Ok {
            consultation: Some(id),
            ..
        } => id.0,
        other => panic!("expected open pending item, got {other:?}"),
    };
    assert_eq!(core.blocked_commissions(&conv).len(), 1);
    let ts_open = core
        .topic_status(&conv)
        .unwrap_or_else(|| panic!("no topic"));
    assert!(ts_open.waiting_for_human);
    let snap_open = super::topic_snapshot(&ts_open, now, &c, &reports, &Chosen::default());
    assert_eq!(snap_open["waiting_for_human"], true);
    let serialized = snap_open.to_string();
    assert!(!serialized.contains(secret_what), "{serialized}");
    assert!(!serialized.contains(secret_why), "{serialized}");

    // Resolve the item (/pending done) -> waiting_for_human becomes false.
    let cleared = core
        .take_off(Timestamp(6_000), &conv, &item_id)
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(cleared.is_some());
    assert!(core.blocked_commissions(&conv).is_empty());
    let ts_done = core
        .topic_status(&conv)
        .unwrap_or_else(|| panic!("no topic"));
    assert!(!ts_done.waiting_for_human);
    let snap_done = super::topic_snapshot(&ts_done, now, &c, &reports, &Chosen::default());
    assert_eq!(snap_done["waiting_for_human"], false);
}
