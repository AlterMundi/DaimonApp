use super::*;
use daimon_core::ids::{ConversationId, SessionId, Timestamp, TurnId};
use daimon_core::model::{Author, Brake, Goal, RefusalReason, ResultPart, Spend};
use daimon_core::observe::TurnView;

const KEY: &str = "100:8";

fn alerts() -> AlertsConfig {
    serde_json::from_value(json!({
        "command": ["true"], "producer_id": "p", "receiving_scope": "s", "resource_ref": "r",
        "general": "100:7"
    }))
    .unwrap_or_else(|e| panic!("{e}"))
}

fn turn(n: u64, continuation: bool, result: TurnResult) -> TurnView {
    TurnView {
        id: TurnId::new(format!("t-e{n:010}")),
        conversation: ConversationId::new(KEY),
        session: SessionId::new("100:8~1"),
        continuation,
        state: "finished".into(),
        result: Some(result),
        originals: Vec::new(),
        progress: Vec::new(),
        stopped_early: None,
        rest_requested: false,
    }
}

fn completed() -> TurnResult {
    TurnResult::completed(vec![ResultPart {
        text: "ok".into(),
        audience: None,
    }])
}

fn refused() -> TurnResult {
    TurnResult::RefusedBeforeWork {
        reason: RefusalReason::Unavailable,
        reset: None,
    }
}

fn obs(turns: Vec<TurnView>) -> Observation {
    Observation {
        conversations: Vec::new(),
        originals: Vec::new(),
        turns,
        deliveries: Vec::new(),
        consultations: Vec::new(),
        goals: Vec::new(),
        holds: Vec::new(),
        topics: Vec::new(),
        reserved_attachment_bytes: 0,
    }
}

fn goal(braked: bool) -> Goal {
    Goal {
        conversation: ConversationId::new(KEY),
        session: SessionId::new("100:8~1"),
        objective: "o".into(),
        revision: 1,
        status: GoalStatus::Active,
        paused_by: None,
        budget: None,
        accounting: Spend::default(),
        native_goal_ref: None,
        updated_by: Author::Core,
        updated_at: Timestamp(1),
        braked: braked.then(|| Brake {
            revision: 1,
            reason: "repetition".into(),
            at: Timestamp(1),
        }),
        waiting: None,
        woken: None,
    }
}

#[test]
fn three_failed_turns_in_a_row_open_an_episode_and_a_completed_one_ends_it() {
    let mut state = State::default();
    let two = obs(vec![
        turn(1, false, completed()),
        turn(2, false, refused()),
        turn(3, false, refused()),
    ]);
    assert!(failing(&two, KEY, None, &mut state, 0, 1).is_empty());
    let three = obs(vec![
        turn(2, false, refused()),
        turn(3, false, TurnResult::Uncertain),
        turn(4, false, refused()),
    ]);
    let found = failing(&three, KEY, None, &mut state, 0, 1);
    assert_eq!(
        found.get(&Kind::TopicTurns).map(String::as_str),
        Some("refused_unavailable")
    );
    // A human stop is not a failure, and ends no streak by itself.
    let stopped = TurnResult::interrupted(InterruptCause::Requested);
    let four = obs(vec![
        turn(2, false, refused()),
        turn(3, false, refused()),
        turn(4, false, refused()),
        turn(5, false, stopped),
    ]);
    assert!(
        failing(&four, KEY, None, &mut state, 0, 1).is_empty(),
        "a stop is the newest turn: no streak at the tail"
    );
    assert!(decide(&alerts(), KEY, "Rewrite", &mut state, found, 5_000));
    let e = state.episodes[&Kind::TopicTurns].clone();
    assert_eq!(e.open.0["phase"], "topic_turns");
    assert_eq!(e.open.0["revision"], 1);
    assert_eq!(e.incident, "core-topic_turns-100_8-5000");
    // Seen again: nothing new.
    let again = failing(&three, KEY, None, &mut state, 6_000, 1);
    assert!(!decide(&alerts(), KEY, "Rewrite", &mut state, again, 6_000));
    let healed = obs(vec![turn(4, false, refused()), turn(5, false, completed())]);
    let found = failing(&healed, KEY, None, &mut state, 7_000, 1);
    assert!(decide(&alerts(), KEY, "Rewrite", &mut state, found, 7_000));
    let (resolved, accepted) = state.episodes[&Kind::TopicTurns]
        .resolved
        .clone()
        .unwrap_or_else(|| panic!("not resolved"));
    assert!(!accepted);
    assert_eq!(
        (
            resolved["revision"].clone(),
            resolved["processing_state"].clone()
        ),
        (json!(2), json!("resolved"))
    );
    for field in [
        "producer_id",
        "incident_id",
        "operation_id",
        "receiving_scope",
        "source_at",
        "phase",
        "resource_ref",
    ] {
        assert_eq!(
            resolved[field], e.open.0[field],
            "immutable provenance: {field}"
        );
    }
}

#[test]
fn identity_loop_brake_and_a_failed_goal_are_episodes() {
    let mut state = State::default();
    let found = failing(&obs(vec![]), KEY, Some("not owner-only"), &mut state, 0, 1);
    assert_eq!(
        found.get(&Kind::Identity).map(String::as_str),
        Some("standing_identity_invalid")
    );
    let mut o = obs(vec![]);
    o.goals = vec![goal(true)];
    assert!(failing(&o, KEY, None, &mut state, 0, 1).contains_key(&Kind::LoopBrake));
    // A goal whose last continuation failed is told only after the delay.
    let mut o = obs(vec![turn(1, true, completed()), turn(2, true, refused())]);
    o.goals = vec![goal(false)];
    assert!(!failing(&o, KEY, None, &mut state, 1_000, 600_000).contains_key(&Kind::GoalRecovery));
    assert!(failing(&o, KEY, None, &mut state, 601_000, 600_000).contains_key(&Kind::GoalRecovery));
    o.turns.push(turn(3, true, completed()));
    assert!(
        !failing(&o, KEY, None, &mut state, 602_000, 600_000).contains_key(&Kind::GoalRecovery)
    );
    assert_eq!(state.goal_failing_since, None);
}

#[test]
fn a_resolution_waits_for_its_open_and_the_general_reads_an_attributed_notice() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let flag = Flag(std::sync::Mutex::new(
        daimon_engine_flag::FlagStore::open(&dir.path().join("flag.sqlite"))
            .unwrap_or_else(|e| panic!("{e}")),
    ));
    let config: Config = serde_json::from_value(json!({
        "dir": dir.path(), "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": KEY, "name": "Rewrite", "harness": "h"},
        "flag_store": dir.path().join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
        "status": "127.0.0.1:0", "ready_file": dir.path().join("r"), "human": "100",
        "being": "b", "embodiment": "e"
    }))
    .unwrap_or_else(|e| panic!("{e}"));
    let mut a = alerts();
    // A command that refuses everything: nothing is accepted.
    a.command = vec!["false".into()];
    let mut state = State::default();
    let mut found = Failing::new();
    found.insert(Kind::LoopBrake, "loop_brake".into());
    decide(&a, KEY, "Rewrite", &mut state, found, 1_000);
    decide(&a, KEY, "Rewrite", &mut state, Failing::new(), 2_000);
    deliver(&config, &a, &flag, &mut state);
    let e = &state.episodes[&Kind::LoopBrake];
    assert!(
        !e.open.1 && !e.resolved.as_ref().is_some_and(|r| r.1),
        "a refused open holds its resolution"
    );
    assert_eq!(e.told, ["open", "resolved"]);
    let journal = flag
        .with(|s| s.journal(&ConversationKey::new("100:7")))
        .and_then(Result::ok)
        .unwrap_or_default();
    assert_eq!(journal.len(), 2);
    let text = journal[0].payload["text"].as_str().unwrap_or_default();
    assert!(
        text.starts_with("[Core topic alert · core-loop_brake-100_8-1000 · open]"),
        "{text}"
    );
    assert!(text.contains("not human speech"), "{text}");
    assert_eq!(journal[0].payload["module"], "alerts");
    // Told once: delivered again, nothing more is journaled.
    deliver(&config, &a, &flag, &mut state);
    let again = flag
        .with(|s| s.journal(&ConversationKey::new("100:7")))
        .and_then(Result::ok)
        .unwrap_or_default();
    assert_eq!(again.len(), 2);
}
