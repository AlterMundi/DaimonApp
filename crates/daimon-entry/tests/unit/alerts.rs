use super::*;
use daimon_core::ids::{ConversationId, SessionId, Timestamp, TurnId};
use daimon_core::model::{Author, Brake, Goal, RefusalReason, ResultPart, Spend};
use daimon_core::observe::{ConversationView, TurnView};
use daimon_engine_flag::{PauseAsk, PauseState};

const KEY: &str = "100:8";
const S1: &str = "100:8~1";
const S2: &str = "100:8~2";
const MIN: u64 = 60_000;

fn alerts() -> AlertsConfig {
    serde_json::from_value(json!({
        "command": ["true"], "producer_id": "p", "receiving_scope": "s", "resource_ref": "r",
        "general": "100:7"
    }))
    .unwrap_or_else(|e| panic!("{e}"))
}

fn topic() -> Topic<'static> {
    Topic {
        key: KEY,
        name: "Rewrite",
        general: Some("100:7"),
    }
}

/// A turn of `session` that finished at `at` ms.
fn turn(n: u64, session: &str, at: u64, result: TurnResult) -> TurnView {
    TurnView {
        id: TurnId::new(format!("t-e{n:010}")),
        conversation: ConversationId::new(KEY),
        session: SessionId::new(session),
        continuation: false,
        state: "finished".into(),
        result: Some(result),
        originals: Vec::new(),
        progress: Vec::new(),
        stopped_early: None,
        rest_requested: false,
        project: None,
        provenance: daimon_core::provenance::Provenance::of(daimon_core::provenance::Born::Word {
            about: None,
        }),
        started_at: Timestamp(at.saturating_sub(10)),
        finished_at: Some(Timestamp(at)),
        goal_revision: None,
        for_another: false,
    }
}

fn continuation(n: u64, session: &str, at: u64, revision: u64, result: TurnResult) -> TurnView {
    TurnView {
        continuation: true,
        goal_revision: Some(revision),
        ..turn(n, session, at, result)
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

fn stopped() -> TurnResult {
    TurnResult::interrupted(InterruptCause::Requested)
}

fn conv(session: &str, session_state: &str) -> ConversationView {
    ConversationView {
        id: ConversationId::new(KEY),
        harness: Some("h".into()),
        session: Some(SessionId::new(session)),
        revision: 1,
        session_state: session_state.into(),
        failed_opens: 0,
        held_by: None,
        serving: session_state == "open",
        stopped: false,
        stop_state: None,
        workspace: "/w".into(),
        relocating_to: None,
        native_session: None,
        identity: None,
        external_writes: false,
        loop_paused: None,
        failures_held: None,
        failures_retry_at: None,
        failures_trial: None,
        lifted_by: None,
        goal_waiting: None,
        kept_texts: Vec::new(),
        compacted: None,
        restorations: Vec::new(),
    }
}

fn obs(session: &str, turns: Vec<TurnView>) -> Observation {
    Observation {
        projects: Vec::new(),
        conversations: vec![conv(session, "open")],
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

fn goal(session: &str, revision: u64, braked: bool) -> Goal {
    Goal {
        conversation: ConversationId::new(KEY),
        session: SessionId::new(session),
        objective: "o".into(),
        revision,
        status: GoalStatus::Active,
        paused_by: None,
        budget: None,
        accounting: Spend::default(),
        native_goal_ref: None,
        updated_by: Author::Core,
        updated_at: Timestamp(1),
        braked: braked.then(|| Brake {
            revision,
            reason: "repetition".into(),
            at: Timestamp(1),
        }),
        waiting: None,
        woken: None,
        decided_at: None,
    }
}

/// One observation through the client, as `run` does: what is failing,
/// then the decisions.
fn step(state: &mut State, o: &Observation, now_ms: u64) -> Failing {
    let found = failing(o, KEY, None, state, now_ms, 600_000);
    decide(
        &alerts(),
        &topic(),
        state,
        &found,
        newest_failure(o, KEY),
        now_ms,
    );
    found
}

/// What a crash leaves: the state as it was last written.
fn reread(written: &str) -> State {
    serde_json::from_str(written).unwrap_or_else(|e| panic!("{e}"))
}

fn written(state: &State) -> String {
    serde_json::to_string(state).unwrap_or_else(|e| panic!("{e}"))
}

// ---- failed turns, as the old guard ------------------------------------

#[test]
fn three_failures_of_the_session_within_the_hour_open_and_only_a_completed_turn_ends_it() {
    let mut state = State::default();
    let t0 = 10 * 3_600_000;
    let two = obs(
        S1,
        vec![
            turn(1, S1, t0, completed()),
            turn(2, S1, t0 + MIN, refused()),
            turn(3, S1, t0 + 2 * MIN, refused()),
        ],
    );
    assert!(step(&mut state, &two, t0 + 3 * MIN).is_empty());
    // A human stop between them is neutral: it neither counts nor breaks it.
    let mut three = two.clone();
    three.turns.push(turn(4, S1, t0 + 3 * MIN, stopped()));
    three
        .turns
        .push(turn(5, S1, t0 + 4 * MIN, TurnResult::Uncertain));
    let found = step(&mut state, &three, t0 + 5 * MIN);
    assert_eq!(
        found.get(&Kind::TopicTurns).map(String::as_str),
        Some("uncertain")
    );
    let e = state.active[&Kind::TopicTurns].clone();
    assert_eq!(
        e.incident,
        format!("core-topic_turns-100_8-{}", t0 + 5 * MIN)
    );
    assert_eq!(e.newest_failure, Some(t0 + 4 * MIN));
    // A later stop, and time, resolve nothing: no work completed.
    let mut later = three.clone();
    later.turns.push(turn(6, S1, t0 + 6 * MIN, stopped()));
    step(&mut state, &later, t0 + 3 * 3_600_000);
    assert!(state.active.contains_key(&Kind::TopicTurns));
    assert_eq!(state.outbox.len(), 1, "only its open is owed");
    later.turns.push(turn(7, S1, t0 + 7 * MIN, completed()));
    step(&mut state, &later, t0 + 3 * 3_600_000 + 1);
    assert!(state.active.is_empty());
    let resolved = &state.outbox[1];
    assert_eq!(resolved.stage, Stage::Resolved);
    assert_eq!(resolved.payload["revision"], 2);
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
            resolved.payload[field], e.open[field],
            "immutable provenance: {field}"
        );
    }
}

#[test]
fn the_person_is_told_once_of_failed_turns_with_the_way_out_and_once_of_their_end() {
    let mut s = State::default();
    assert_eq!(person(&s, None), None, "nothing failed");
    let of = |s: &mut State, kind: Kind, why: &str, at: u64| {
        let now = Failing::from([(kind, why.to_string())]);
        decide(&alerts(), &topic(), s, &now, None, at);
    };
    of(&mut s, Kind::LoopBrake, "loop_brake", MIN);
    assert_eq!(person(&s, None), None, "another kind is not told here");
    of(&mut s, Kind::TopicTurns, "refused_unavailable", 2 * MIN);
    let (told, text) = person(&s, None).unwrap_or_else(|| panic!("not told"));
    assert!(
        text.contains("session was unavailable") && text.contains("/renew"),
        "{text}"
    );
    assert_eq!(
        person(&reread(&written(&s)), Some(&told)),
        None,
        "told twice"
    );
    decide(&alerts(), &topic(), &mut s, &Failing::new(), None, 3 * MIN);
    let (clear, text) = person(&s, Some(&told)).unwrap_or_else(|| panic!("no all-clear"));
    assert_eq!(text, "This conversation is answering again.");
    assert_eq!(person(&s, Some(&clear)), None, "cleared twice");
    of(&mut s, Kind::TopicTurns, "quota_after_work", 4 * MIN);
    let (again, text) = person(&s, Some(&clear)).unwrap_or_else(|| panic!("not told again"));
    assert_ne!(again, told);
    assert!(
        text.contains("usage limit") && !text.contains("/renew") && !text.contains("send it again"),
        "{text}"
    );
    // An episode opened by a release before this one names no cause.
    let mut before = serde_json::to_value(&s).unwrap_or_else(|e| panic!("{e}"));
    before["active"]["topic_turns"]
        .as_object_mut()
        .map(|a| a.remove("reason"));
    let before: State = serde_json::from_value(before).unwrap_or_else(|e| panic!("{e}"));
    let (_, text) = person(&before, None).unwrap_or_else(|| panic!("not told"));
    assert!(
        text.starts_with("This conversation failed several times in a row. "),
        "{text}"
    );
}

#[test]
fn stale_or_spread_failures_and_another_sessions_open_nothing() {
    let t0 = 10 * 3_600_000;
    let mut state = State::default();
    // Three, but the newest is more than an hour old.
    let old = obs(
        S1,
        vec![
            turn(1, S1, t0, refused()),
            turn(2, S1, t0 + MIN, refused()),
            turn(3, S1, t0 + 2 * MIN, refused()),
        ],
    );
    assert!(step(&mut state, &old, t0 + 2 * MIN + 3_600_001).is_empty());
    // Three, more than an hour apart.
    let spread = obs(
        S1,
        vec![
            turn(1, S1, t0, refused()),
            turn(2, S1, t0 + 50 * MIN, refused()),
            turn(3, S1, t0 + 70 * MIN, refused()),
        ],
    );
    assert!(step(&mut state, &spread, t0 + 71 * MIN).is_empty());
    // A renewed session does not inherit the failures of the one before.
    let renewed = obs(
        S2,
        vec![
            turn(1, S1, t0, refused()),
            turn(2, S1, t0 + MIN, refused()),
            turn(3, S2, t0 + 2 * MIN, refused()),
        ],
    );
    assert!(step(&mut state, &renewed, t0 + 3 * MIN).is_empty());
    assert!(state.outbox.is_empty());
}

// ---- a session that does not open --------------------------------------

/// Its turns never begin, so no failed turn tells it. The count starts again
/// with the entry: only a worker that opened the session ends the episode.
#[test]
fn a_session_that_does_not_open_is_an_episode_until_one_opens_it() {
    let mut state = State::default();
    let at = |opens: u32, serving: bool| {
        let mut o = obs(S1, Vec::new());
        o.conversations[0].failed_opens = opens;
        o.conversations[0].serving = serving;
        o
    };
    let has = |f: Failing| f.contains_key(&Kind::SessionStart);
    assert!(!has(step(&mut state, &at(2, false), 1)));
    assert!(has(step(&mut state, &at(3, false), 2)));
    // The entry started again: nothing counted yet, and nothing opened.
    assert!(has(step(&mut state, &at(0, false), 3)));
    assert!(!has(step(&mut state, &at(0, true), 4)));
    // One that never failed is not an episode, open or not.
    assert!(!has(step(&mut state, &at(0, false), 5)));
    let stages: Vec<_> = state
        .outbox
        .iter()
        .map(|p| (p.kind.as_str(), p.stage))
        .collect();
    assert_eq!(
        stages,
        [
            ("session_start", Stage::Open),
            ("session_start", Stage::Resolved)
        ]
    );
}

/// #2080: somebody has to end the process that has it. The alert says which
/// and how, once, and lasts until the session opens.
#[test]
fn a_session_that_a_process_has_is_its_own_episode() {
    let config = Path::new("/etc/entry.json");
    let mut state = State::default();
    let at = |opens: u32, stopped: Option<bool>, serving: bool| {
        let mut o = obs(S1, Vec::new());
        let c = &mut o.conversations[0];
        (c.failed_opens, c.serving) = (opens, serving);
        c.held_by = stopped.map(|stopped| Holder {
            pid: 42,
            start: 7,
            stopped,
            // Of another session with the same native one.
            session: Some(SessionId::new("held")),
            unwritten: None,
        });
        o
    };
    let mut step = |o: &Observation| {
        let mut found = failing(o, KEY, None, &mut state, 1, 600_000);
        assert!(!found.contains_key(&Kind::SessionStart));
        found.extend(held(o, KEY, config, &state).map(|why| (Kind::SessionHeld, why)));
        decide(&alerts(), &topic(), &mut state, &found, None, 1);
        found.contains_key(&Kind::SessionHeld)
    };
    assert!(!step(&at(1, Some(false), false)));
    assert!(step(&at(2, Some(false), false)));
    assert!(step(&at(9, Some(true), false)));
    // The entry started again.
    assert!(step(&at(0, None, false)));
    assert!(!step(&at(0, None, true)));
    assert!(!step(&at(0, None, false)));
    let stages: Vec<_> = (state.outbox.iter())
        .map(|p| (p.kind.as_str(), p.stage))
        .collect();
    assert_eq!(
        stages,
        [
            ("session_held", Stage::Open),
            ("session_held", Stage::Resolved),
            // Paused, its end takes something else.
            ("session_held", Stage::Open),
            ("session_held", Stage::Resolved)
        ]
    );
    let open = &state.outbox[0].payload;
    let text = |key: &str| open[key].as_str().unwrap_or_default().to_string();
    assert!(text("summary").contains("process 42 (start 7) still has it"));
    let ends =
        " end-leftover /etc/entry.json --session held --pid 42 --start 7 --by WHO --reason WHY";
    assert!(text("action").ends_with(ends), "{}", text("action"));
    // One that was paused takes a person's word.
    let why = held(&at(2, Some(true), false), KEY, config, &State::default());
    let why = why.unwrap_or_default();
    assert!(why.contains("with --stopped and --unwritten too") && why.contains(ends));
    assert!(why.contains("not known") && !why.contains("loses it"));
    // Its answer would be lost, and a record without its session has no command.
    let mut o = at(2, Some(false), false);
    let by = |o: &mut Observation, change: fn(&mut Holder)| {
        o.conversations[0].held_by.as_mut().map(change);
    };
    by(&mut o, |h| h.unwritten = Some(true));
    let why = held(&o, KEY, config, &State::default()).unwrap_or_default();
    assert!(why.contains("loses it") && why.contains("with --unwritten too") && why.contains(ends));
    // That it is stopped does not hide it.
    by(&mut o, |h| h.stopped = true);
    let why = held(&o, KEY, config, &State::default()).unwrap_or_default();
    assert!(why.contains("somebody paused it") && why.contains("loses it"));
    assert!(why.contains("--stopped and --unwritten too"));
    by(&mut o, |h| h.session = None);
    let why = held(&o, KEY, config, &State::default()).unwrap_or_default();
    assert!(why.contains("no command") && !why.contains("end-leftover"));
    assert!(why.contains("loses it"));
    assert_eq!(holders(&o, KEY, config)[0]["ends_it"], json!(null));
    // Only its own word that it has none takes no flag.
    let needs = |o: &Observation| holders(o, KEY, config)[0]["needs"].clone();
    let word = |flags: &str| json!(format!("only with a person's word, and with {flags} too"));
    let mut o = at(2, Some(false), false);
    // With paths as long as the ones in use, the command is not cut.
    let exe = std::env::current_exe().map_or(0, |e| e.display().to_string().len());
    let long = format!("/{}", "x".repeat(150usize.saturating_sub(exe)));
    for stopped in [false, true] {
        for unwritten in [None, Some(true)] {
            let mut o = at(2, Some(stopped), false);
            if let Some(h) = o.conversations[0].held_by.as_mut() {
                h.unwritten = unwritten;
            }
            let why = held(&o, KEY, Path::new(&long), &State::default()).unwrap_or_default();
            let (_, action) = summary(Kind::SessionHeld, &why, "x");
            assert!(within(&action, 470).ends_with("--reason WHY"), "{action}");
        }
    }
    // Where it is not known, whoever keeps the host decides, once they looked.
    let host = "with --unwritten too, by whoever keeps the host, once seen that it is hung: an answer may be lost";
    assert_eq!(needs(&o), json!(host));
    let why = held(&o, KEY, config, &State::default()).unwrap_or_default();
    assert!(why.contains(host) && !why.contains("a person's word"));
    by(&mut o, |h| h.stopped = true);
    assert_eq!(needs(&o), word("--stopped and --unwritten"));
    by(&mut o, |h| (h.stopped, h.unwritten) = (false, Some(true)));
    assert_eq!(needs(&o), word("--unwritten"));
    by(&mut o, |h| h.unwritten = Some(false));
    assert_eq!(needs(&o), json!(null));
    // Another process has it: the first command is worth nothing.
    let mut state = State::default();
    let mut open = |o: &Observation| {
        let why = held(o, KEY, config, &state).map(|why| (Kind::SessionHeld, why));
        decide(
            &alerts(),
            &topic(),
            &mut state,
            &why.into_iter().collect(),
            None,
            1,
        );
        let all = state.outbox.iter();
        all.map(|p| {
            (
                p.stage,
                p.payload["action"].to_string().contains("--pid 43"),
            )
        })
        .collect::<Vec<_>>()
    };
    let mut o = at(2, Some(false), false);
    assert_eq!(open(&o), [(Stage::Open, false)]);
    by(&mut o, |h| h.pid = 43);
    let all = [
        (Stage::Open, false),
        (Stage::Resolved, false),
        (Stage::Open, true),
    ];
    assert_eq!(open(&o), all);
    assert_eq!(open(&o), all);
    // It turns out that its end loses an answer, or it is paused: the action
    // of before is not right.
    by(&mut o, |h| h.unwritten = Some(true));
    assert_eq!(open(&o).len(), 5);
    by(&mut o, |h| h.stopped = true);
    assert_eq!((open(&o).len(), open(&o).len()), (7, 7));
    // It does not open for another reason now.
    assert!(held(&at(2, None, false), KEY, config, &state).is_none());
    let [shown] = &holders(&at(1, Some(true), false), KEY, config)[..] else {
        panic!("not shown")
    };
    assert_eq!(
        (&shown["pid"], &shown["stopped"]),
        (&json!(42), &json!(true))
    );
}

// ---- identity, loop brake, goal recovery -------------------------------

#[test]
fn identity_matches_the_fence_reason_exactly() {
    let mut state = State::default();
    let mut o = obs(S1, Vec::new());
    o.conversations[0].session_state = "fenced:OpenFailed { reason: \"Identity file\" }".into();
    assert!(!failing(&o, KEY, None, &mut state, 0, 1).contains_key(&Kind::Identity));
    o.conversations[0].session_state = "fenced:IdentityRefused".into();
    assert_eq!(
        failing(&o, KEY, None, &mut state, 0, 1)
            .get(&Kind::Identity)
            .map(String::as_str),
        Some("identity_refused")
    );
    let o = obs(S1, Vec::new());
    assert_eq!(
        failing(&o, KEY, Some("not owner-only"), &mut state, 0, 1)
            .get(&Kind::Identity)
            .map(String::as_str),
        Some("standing_identity_invalid")
    );
    let mut o = obs(S1, Vec::new());
    o.goals = vec![goal(S1, 1, true)];
    assert!(failing(&o, KEY, None, &mut state, 0, 1).contains_key(&Kind::LoopBrake));
}

/// The alert names the reason of the pause and what lifts it, as the core does.
#[test]
fn a_loop_brake_alert_says_why_and_what_lifts_it() {
    let mut o = obs(S1, Vec::new());
    o.conversations[0].loop_paused = Some(daimon_core::model::LoopPause {
        reason: "50 rounds of requests".into(),
        at: Timestamp(1),
        stalled: false,
    });
    o.conversations[0].lifted_by = Some("Only a message lifts it.".into());
    let found = failing(&o, KEY, None, &mut State::default(), 0, 1);
    let reason = &found[&Kind::LoopBrake];
    let open = open_payload(&alerts(), "i", Kind::LoopBrake, reason, "Rewrite", 1);
    let text = |key: &str| open[key].as_str().unwrap_or_default().to_string();
    assert!(text("summary").ends_with("or its goal: 50 rounds of requests."));
    assert!(text("action").starts_with("Only a message lifts it. "));
    assert_eq!(text("problem_code"), "dispatch_unresolved");
}

#[test]
fn a_goal_is_told_for_its_own_failed_continuations_and_a_replacement_supersedes_them() {
    let mut state = State::default();
    let mut o = obs(S1, vec![continuation(1, S1, 1_000, 1, refused())]);
    o.goals = vec![goal(S1, 1, false)];
    assert!(!step(&mut state, &o, 2_000).contains_key(&Kind::GoalRecovery));
    assert_eq!(state.goal.as_ref().map(|c| c.since_ms), Some(2_000));
    // The goal and its session are replaced: no continuation of it yet.
    let mut replaced = obs(S2, vec![continuation(1, S1, 1_000, 1, refused())]);
    replaced.goals = vec![goal(S2, 2, false)];
    assert!(!step(&mut state, &replaced, 700_000).contains_key(&Kind::GoalRecovery));
    assert_eq!(state.goal, None, "the chain of the old goal is gone");
    // Its own continuation fails: its chain starts then.
    replaced
        .turns
        .push(continuation(2, S2, 800_000, 2, refused()));
    assert!(!step(&mut state, &replaced, 801_000).contains_key(&Kind::GoalRecovery));
    assert!(step(&mut state, &replaced, 1_401_000).contains_key(&Kind::GoalRecovery));
    // A new revision supersedes it: the episode resolves.
    let mut newer = replaced.clone();
    newer.goals = vec![goal(S2, 3, false)];
    assert!(!step(&mut state, &newer, 1_402_000).contains_key(&Kind::GoalRecovery));
    assert!(!state.active.contains_key(&Kind::GoalRecovery));
    assert_eq!(
        state.outbox.last().map(|p| (p.kind.as_str(), p.stage)),
        Some(("goal_recovery", Stage::Resolved))
    );
}

// ---- persistence, recurrence and order ----------------------------------

#[test]
fn a_decision_written_before_delivery_survives_a_crash_with_one_incident() {
    // The review's probe: one continuous loop-brake episode at 1000 and
    // 6000 ms, the memory dropped after the first delivery attempt.
    let mut state = State::default();
    let mut o = obs(S1, Vec::new());
    o.goals = vec![goal(S1, 1, true)];
    step(&mut state, &o, 1_000);
    let disk = written(&state);
    let mut refused_offers = Vec::new();
    deliver(
        &mut state,
        &mut |p| {
            refused_offers.push(p.clone());
            Err("refused".into())
        },
        Some(&mut |_, _| Ok(())),
        &mut |_| true,
    );
    let mut state = reread(&disk);
    step(&mut state, &o, 6_000);
    assert_eq!(state.outbox.len(), 1, "{:?}", state.outbox);
    assert_eq!(
        state.outbox[0].payload, refused_offers[0],
        "the same content"
    );
}

#[test]
fn a_crash_after_each_acceptance_replays_the_same_content_under_the_same_key() {
    let mut state = State::default();
    let mut o = obs(S1, Vec::new());
    o.goals = vec![goal(S1, 1, true)];
    step(&mut state, &o, 1_000);
    o.goals = vec![goal(S1, 1, false)];
    step(&mut state, &o, 2_000);
    assert_eq!(
        state.outbox.iter().map(|p| p.stage).collect::<Vec<_>>(),
        [Stage::Open, Stage::Resolved]
    );
    let mut disk = written(&state);
    let mut service: Vec<Value> = Vec::new();
    let mut general: Vec<Value> = Vec::new();
    // Each acceptance, at each destination, is followed by a crash before
    // its checkpoint: the state is read again as it was last written.
    let mut crashed = false;
    for _ in 0..20 {
        let mut s = reread(&disk);
        if s.outbox.is_empty() {
            break;
        }
        deliver(
            &mut s,
            &mut |p| {
                service.push(p.clone());
                Ok(())
            },
            Some(&mut |_, n| {
                general.push(n.clone());
                Ok(())
            }),
            &mut |next| {
                // Every other checkpoint is lost to a crash.
                if crashed {
                    disk = written(next);
                    crashed = false;
                    true
                } else {
                    crashed = true;
                    false
                }
            },
        );
    }
    assert!(reread(&disk).outbox.is_empty(), "settled at last");
    let distinct = |v: &[Value]| {
        v.iter()
            .map(ToString::to_string)
            .collect::<std::collections::BTreeSet<_>>()
    };
    let opened = service.iter().filter(|p| p["revision"] == 1).count();
    assert!(opened >= 2, "the open was replayed: {service:?}");
    assert_eq!(
        distinct(&service).len(),
        2,
        "one exact open, one exact resolution"
    );
    let keys: std::collections::BTreeSet<_> =
        general.iter().map(|n| n["dedup"].to_string()).collect();
    assert_eq!(keys.len(), 2, "one journal key per stage: {general:?}");
    assert_eq!(distinct(&general).len(), 2);
    // Revision 2 never before revision 1, at either destination.
    let first_resolved = service.iter().position(|p| p["revision"] == 2);
    let first_open = service.iter().position(|p| p["revision"] == 1);
    assert!(first_open < first_resolved);
}

#[test]
fn an_episode_that_ends_and_comes_back_during_an_outage_opens_again_in_order() {
    let mut state = State::default();
    let mut braked = obs(S1, Vec::new());
    braked.goals = vec![goal(S1, 1, true)];
    let mut clear = obs(S1, Vec::new());
    clear.goals = vec![goal(S1, 1, false)];
    step(&mut state, &braked, 1_000);
    step(&mut state, &clear, 2_000);
    step(&mut state, &braked, 3_000);
    step(&mut state, &clear, 4_000);
    let order: Vec<_> = state
        .outbox
        .iter()
        .map(|p| (p.incident.clone(), p.stage))
        .collect();
    assert_eq!(
        order,
        [
            ("core-loop_brake-100_8-1000".to_string(), Stage::Open),
            ("core-loop_brake-100_8-1000".to_string(), Stage::Resolved),
            ("core-loop_brake-100_8-3000".to_string(), Stage::Open),
            ("core-loop_brake-100_8-3000".to_string(), Stage::Resolved),
        ]
    );
    // The outage ends; the general fails once on its first notice.
    let mut service = Vec::new();
    let mut general = Vec::new();
    let mut first = true;
    let offer = |state: &mut State,
                 service: &mut Vec<String>,
                 general: &mut Vec<String>,
                 first: &mut bool| {
        deliver(
            state,
            &mut |p| {
                service.push(format!("{}#{}", p["incident_id"], p["revision"]));
                Ok(())
            },
            Some(&mut |_, n| {
                if std::mem::take(first) {
                    return Err("busy".into());
                }
                general.push(n["source"].to_string());
                Ok(())
            }),
            &mut |_| true,
        );
    };
    offer(&mut state, &mut service, &mut general, &mut first);
    assert!(general.is_empty(), "nothing after a failed first notice");
    assert_eq!(
        state.outbox.len(),
        4,
        "the service took all; the general none"
    );
    offer(&mut state, &mut service, &mut general, &mut first);
    assert_eq!(
        general,
        [
            "\"core-loop_brake-100_8-1000:open\"",
            "\"core-loop_brake-100_8-1000:resolved\"",
            "\"core-loop_brake-100_8-3000:open\"",
            "\"core-loop_brake-100_8-3000:resolved\"",
        ]
    );
    assert_eq!(service.len(), 4);
    assert!(state.outbox.is_empty());
}

#[test]
fn a_full_outbox_defers_new_episodes_visibly_and_keeps_resolutions() {
    let mut state = State::default();
    for i in 0..MAX_OUTBOX {
        state.outbox.push(Pending {
            incident: format!("x{i}"),
            to: None,
            kind: Kind::Identity.name().into(),
            stage: Stage::Open,
            payload: json!({}),
            notice: None,
            accepted: false,
            told: true,
        });
    }
    let mut braked = obs(S1, Vec::new());
    braked.goals = vec![goal(S1, 1, true)];
    step(&mut state, &braked, 1_000);
    assert_eq!(state.overflow, 1);
    assert!(state.active.is_empty(), "opened once there is room");
    state.outbox.truncate(MAX_OUTBOX - 1);
    step(&mut state, &braked, 2_000);
    assert!(state.active.contains_key(&Kind::LoopBrake));
    // Full again: its resolution still has its place.
    let mut clear = obs(S1, Vec::new());
    clear.goals = vec![goal(S1, 1, false)];
    step(&mut state, &clear, 3_000);
    assert_eq!(state.outbox.len(), MAX_OUTBOX + 1);
    assert_eq!(state.outbox.last().map(|p| p.stage), Some(Stage::Resolved));
}

#[test]
fn the_general_reads_an_attributed_notice_once_through_the_journal() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let flag = Flag(std::sync::Mutex::new(
        daimon_engine_flag::FlagStore::open(&dir.path().join("flag.sqlite"))
            .unwrap_or_else(|e| panic!("{e}")),
    ));
    let mut state = State::default();
    let mut braked = obs(S1, Vec::new());
    braked.goals = vec![goal(S1, 1, true)];
    step(&mut state, &braked, 1_000);
    let notice = state.outbox[0].notice.clone().unwrap_or_default();
    for _ in 0..2 {
        tell_general(&flag, "100:7", &notice).unwrap_or_else(|e| panic!("{e}"));
    }
    let journal = flag
        .with(|s| s.journal(&ConversationKey::new("100:7")))
        .and_then(Result::ok)
        .unwrap_or_default();
    assert_eq!(journal.len(), 1, "one journal item per key");
    let text = journal[0].payload["text"].as_str().unwrap_or_default();
    assert!(
        text.starts_with("[Core topic alert · core-loop_brake-100_8-1000 · open]"),
        "{text}"
    );
    assert!(text.contains("not human speech"), "{text}");
    assert_eq!(journal[0].payload["module"], "alerts");
    assert_eq!(journal[0].entry, EntryPoint::Alert);
}

// ---- round 2 ------------------------------------------------------------

/// The review's probe: a refused continuation at 2 000 and 597 000 ms, and
/// between the samples one completed at 600 000 and another failed at
/// 601 000. The 602 000 sample starts a fresh interval for that new chain.
#[test]
fn a_completed_continuation_between_samples_starts_a_fresh_goal_interval() {
    let mut state = State::default();
    let mut o = obs(S1, vec![continuation(1, S1, 1_000, 1, refused())]);
    o.goals = vec![goal(S1, 1, false)];
    assert!(!step(&mut state, &o, 2_000).contains_key(&Kind::GoalRecovery));
    o.turns.push(continuation(2, S1, 596_000, 1, refused()));
    assert!(!step(&mut state, &o, 597_000).contains_key(&Kind::GoalRecovery));
    o.turns.push(continuation(3, S1, 600_000, 1, completed()));
    o.turns.push(continuation(4, S1, 601_000, 1, refused()));
    assert!(
        !step(&mut state, &o, 602_000).contains_key(&Kind::GoalRecovery),
        "a failure one second old was told"
    );
    assert_eq!(state.goal.as_ref().map(|c| c.since_ms), Some(602_000));
    assert!(step(&mut state, &o, 1_202_000).contains_key(&Kind::GoalRecovery));
}

/// An open goal episode whose chain is broken by a completion (seen only
/// in the history) resolves before a later chain is told again.
#[test]
fn a_broken_chain_resolves_its_open_episode_before_a_recurrence() {
    let mut state = State::default();
    let mut o = obs(S1, vec![continuation(1, S1, 1_000, 1, refused())]);
    o.goals = vec![goal(S1, 1, false)];
    step(&mut state, &o, 2_000);
    assert!(step(&mut state, &o, 602_000).contains_key(&Kind::GoalRecovery));
    o.turns.push(continuation(2, S1, 603_000, 1, completed()));
    o.turns.push(continuation(3, S1, 604_000, 1, refused()));
    // Restart: the chain is read back from the history.
    let mut state = reread(&written(&state));
    assert!(!step(&mut state, &o, 605_000).contains_key(&Kind::GoalRecovery));
    assert_eq!(
        state.outbox.last().map(|p| (p.kind.as_str(), p.stage)),
        Some(("goal_recovery", Stage::Resolved))
    );
    assert!(step(&mut state, &o, 1_205_000).contains_key(&Kind::GoalRecovery));
    let opens = state
        .outbox
        .iter()
        .filter(|p| p.kind == Kind::GoalRecovery.name() && p.stage == Stage::Open)
        .count();
    assert_eq!(opens, 2, "the recurrence is a new incident");
}

/// An incident's notices all go to the general it was opened for (#1848
/// r3): an open whose acknowledgment was lost, then the configuration
/// names another general (or none) across a restart; the open is offered
/// again to the first one only, and the resolution goes there too.
#[test]
fn a_notice_is_never_redirected_to_another_or_dropped_for_an_absent_general() {
    let mut state = State::default();
    let mut braked = obs(S1, Vec::new());
    braked.goals = vec![goal(S1, 1, true)];
    step(&mut state, &braked, 1_000);
    assert_eq!(state.outbox[0].to.as_deref(), Some("100:7"));
    let mut to = Vec::new();
    deliver(
        &mut state,
        &mut |_| Ok(()),
        Some(&mut |g, _| {
            to.push(g.to_string());
            Err("lost acknowledgment".into())
        }),
        &mut |_| true,
    );
    let disk = written(&state);
    for general in [Some("100:9"), None] {
        let mut s = reread(&disk);
        resolve_braked(&mut s, general);
        assert_eq!(s.outbox[1].stage, Stage::Resolved);
        assert_eq!(s.outbox[1].to.as_deref(), Some("100:7"), "{general:?}");
        assert!(!s.outbox[1].told);
        deliver(
            &mut s,
            &mut |_| Ok(()),
            Some(&mut |g, _| {
                to.push(g.to_string());
                Ok(())
            }),
            &mut |_| true,
        );
        assert!(s.outbox.is_empty(), "{:?}", s.outbox);
    }
    assert_eq!(
        to,
        ["100:7", "100:7", "100:7", "100:7", "100:7"],
        "both stages went to 100:7 each time"
    );
}

/// Clears the brake of `braked` under a configuration naming `general`.
fn resolve_braked(s: &mut State, general: Option<&str>) {
    let topic = Topic {
        key: KEY,
        name: "Rewrite",
        general,
    };
    let mut clear = obs(S1, Vec::new());
    clear.goals = vec![goal(S1, 1, false)];
    let found = failing(&clear, KEY, None, s, 2_000, 600_000);
    decide(&alerts(), &topic, s, &found, None, 2_000);
}

/// The review's probe (#1848 r3): an open delivered to 100:7 and drained
/// from the outbox; after a restart the general is changed or removed. The
/// resolution still goes to 100:7, never to 100:9, and is owed there until
/// journaled; a new incident goes to the general named now.
#[test]
fn a_drained_open_is_resolved_in_the_conversation_it_was_told_to() {
    let mut state = State::default();
    let mut braked = obs(S1, Vec::new());
    braked.goals = vec![goal(S1, 1, true)];
    step(&mut state, &braked, 1_000);
    deliver(
        &mut state,
        &mut |_| Ok(()),
        Some(&mut |_, _| Ok(())),
        &mut |_| true,
    );
    assert!(state.outbox.is_empty());
    let disk = written(&state);
    for general in [Some("100:9"), None] {
        let mut s = reread(&disk);
        resolve_braked(&mut s, general);
        let [resolved] = s.outbox.as_slice() else {
            panic!("{:?}", s.outbox)
        };
        assert_eq!(
            (
                resolved.to.as_deref(),
                resolved.told,
                resolved.notice.is_some()
            ),
            (Some("100:7"), false, true),
            "{general:?}"
        );
        // Accepted by the service, the general unreachable: still owed.
        deliver(
            &mut s,
            &mut |_| Ok(()),
            Some(&mut |_, _| Err("down".into())),
            &mut |_| true,
        );
        assert_eq!(s.outbox.len(), 1, "the resolution for 100:7 was dropped");
        // A new incident goes to the general named now.
        let topic = Topic {
            key: KEY,
            name: "Rewrite",
            general,
        };
        let mut found = Failing::new();
        found.insert(Kind::Identity, "identity_refused".into());
        decide(&alerts(), &topic, &mut s, &found, None, 3_000);
        assert_eq!(s.outbox[1].to.as_deref(), general);
        assert_eq!(s.active[&Kind::Identity].to.as_deref(), general);
    }
}

/// An incident opened with no general keeps that decision: a general named
/// later does not get its resolution alone.
#[test]
fn an_incident_opened_with_no_general_is_resolved_with_none() {
    let mut state = State::default();
    let topic = Topic {
        key: KEY,
        name: "Rewrite",
        general: None,
    };
    let mut found = Failing::new();
    found.insert(Kind::LoopBrake, "loop_brake".into());
    decide(&alerts(), &topic, &mut state, &found, None, 1_000);
    assert!(state.active[&Kind::LoopBrake].pinned);
    deliver(&mut state, &mut |_| Ok(()), None, &mut |_| true);
    assert!(state.outbox.is_empty());
    let mut s = reread(&written(&state));
    resolve_braked(&mut s, Some("100:9"));
    let [resolved] = s.outbox.as_slice() else {
        panic!("{:?}", s.outbox)
    };
    assert_eq!((resolved.to.as_deref(), resolved.told), (None, true));
}

/// An episode written before the destination was kept with it resolves to
/// the general named now, as it did.
#[test]
fn an_episode_written_before_pinning_resolves_to_the_general_named_now() {
    let mut state = State::default();
    let mut braked = obs(S1, Vec::new());
    braked.goals = vec![goal(S1, 1, true)];
    step(&mut state, &braked, 1_000);
    deliver(
        &mut state,
        &mut |_| Ok(()),
        Some(&mut |_, _| Ok(())),
        &mut |_| true,
    );
    let mut legacy: serde_json::Value = serde_json::from_str(&written(&state)).unwrap_or_default();
    for a in legacy["active"]
        .as_object_mut()
        .into_iter()
        .flat_map(|m| m.values_mut())
    {
        a.as_object_mut()
            .map(|o| (o.remove("pinned"), o.remove("to")));
    }
    let mut s = reread(&legacy.to_string());
    assert!(!s.active[&Kind::LoopBrake].pinned);
    resolve_braked(&mut s, Some("100:9"));
    assert_eq!(s.outbox[0].to.as_deref(), Some("100:9"));
}

/// The review's probe (#1848 r3): an open owed to 100:7, which refuses it,
/// and a later incident for 100:9. The failure of 100:7 holds back only
/// 100:7's later notices; 100:9 is told in the same pass.
#[test]
fn a_failing_general_does_not_hold_back_another_ones_notices() {
    let mut state = State::default();
    let mut braked = obs(S1, Vec::new());
    braked.goals = vec![goal(S1, 1, true)];
    step(&mut state, &braked, 1_000);
    let topic = Topic {
        key: KEY,
        name: "Rewrite",
        general: Some("100:9"),
    };
    let mut found = Failing::new();
    found.insert(Kind::LoopBrake, "loop_brake".into());
    found.insert(Kind::Identity, "identity_refused".into());
    decide(&alerts(), &topic, &mut state, &found, None, 2_000);
    // The brake ends: its resolution is owed to 100:7 after its open.
    let mut found = Failing::new();
    found.insert(Kind::Identity, "identity_refused".into());
    decide(&alerts(), &topic, &mut state, &found, None, 3_000);
    let order: Vec<_> = state
        .outbox
        .iter()
        .map(|p| (p.to.clone().unwrap_or_default(), p.stage))
        .collect();
    assert_eq!(
        order,
        [
            ("100:7".to_string(), Stage::Open),
            ("100:9".to_string(), Stage::Open),
            ("100:7".to_string(), Stage::Resolved)
        ]
    );
    let mut offered = Vec::new();
    deliver(
        &mut state,
        &mut |_| Ok(()),
        Some(&mut |g, n| {
            offered.push((
                g.to_string(),
                n["source"].as_str().unwrap_or_default().to_string(),
            ));
            if g == "100:7" {
                Err("down".into())
            } else {
                Ok(())
            }
        }),
        &mut |_| true,
    );
    assert_eq!(
        offered.len(),
        2,
        "100:7's resolution went before its open: {offered:?}"
    );
    assert_eq!(offered[0].0, "100:7");
    assert_eq!(offered[1].0, "100:9");
    let left: Vec<_> = state
        .outbox
        .iter()
        .map(|p| (p.to.clone(), p.stage))
        .collect();
    assert_eq!(
        left,
        [
            (Some("100:7".into()), Stage::Open),
            (Some("100:7".into()), Stage::Resolved)
        ]
    );
}

/// A failed durable checkpoint still stops the whole pass.
#[test]
fn a_failed_checkpoint_stops_every_destination() {
    let mut state = State::default();
    let mut braked = obs(S1, Vec::new());
    braked.goals = vec![goal(S1, 1, true)];
    step(&mut state, &braked, 1_000);
    let topic = Topic {
        key: KEY,
        name: "Rewrite",
        general: Some("100:9"),
    };
    let mut found = Failing::new();
    found.insert(Kind::LoopBrake, "loop_brake".into());
    found.insert(Kind::Identity, "identity_refused".into());
    decide(&alerts(), &topic, &mut state, &found, None, 2_000);
    for p in &mut state.outbox {
        p.accepted = true;
    }
    let mut offered = 0;
    deliver(
        &mut state,
        &mut |_| Ok(()),
        Some(&mut |_, _| {
            offered += 1;
            Ok(())
        }),
        &mut |_| false,
    );
    assert_eq!(
        offered, 1,
        "a notice was delivered after a checkpoint failed"
    );
}

/// With no way to reach the general now, a notice waits: it is never
/// marked told without being journaled.
#[test]
fn an_unreachable_general_keeps_its_notices_owed() {
    let mut state = State::default();
    let mut braked = obs(S1, Vec::new());
    braked.goals = vec![goal(S1, 1, true)];
    step(&mut state, &braked, 1_000);
    deliver(&mut state, &mut |_| Ok(()), None, &mut |_| true);
    assert_eq!(state.outbox.len(), 1);
    assert!(state.outbox[0].accepted && !state.outbox[0].told);
}

fn config_in(dir: &std::path::Path, general: Option<&str>) -> (Config, AlertsConfig) {
    let echo = "import json,sys;p=json.load(sys.stdin);print(json.dumps({k:p[k] for k in \
                ('schema','producer_id','incident_id','revision')}))";
    let a: AlertsConfig = serde_json::from_value(json!({
        "command": ["python3", "-I", "-c", echo], "producer_id": "p", "receiving_scope": "s",
        "resource_ref": "r", "general": general
    }))
    .unwrap_or_else(|e| panic!("{e}"));
    let config: Config = serde_json::from_value(json!({
        "dir": dir, "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": KEY, "name": "Rewrite", "harness": "h"},
        "flag_store": dir.join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
        "status": "127.0.0.1:0", "ready_file": dir.join("r"), "human": "100",
        "being": "b", "embodiment": "e"
    }))
    .unwrap_or_else(|e| panic!("{e}"));
    (config, a)
}

/// The review's probe: a loop-brake open accepted by the service and still
/// owed to the configured general; the start is refused for the identity,
/// twice. Both opens reach the general once each, nothing owed is dropped,
/// and the service gets one identity incident.
#[test]
fn a_refused_start_keeps_and_delivers_what_is_owed_to_the_general() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let (config, a) = config_in(dir.path(), Some("100:7"));
    let flag = Flag(std::sync::Mutex::new(
        daimon_engine_flag::FlagStore::open(&dir.path().join("flag.sqlite"))
            .unwrap_or_else(|e| panic!("{e}")),
    ));
    let mut state = State::default();
    let mut braked = obs(S1, Vec::new());
    braked.goals = vec![goal(S1, 1, true)];
    step(&mut state, &braked, 1_000);
    state.outbox[0].accepted = true;
    save(&config, &state).unwrap_or_else(|e| panic!("{e}"));
    for _ in 0..2 {
        startup_refused(&config, &a, &flag, "no valid revision is kept");
    }
    let journal = flag
        .with(|s| s.journal(&ConversationKey::new("100:7")))
        .and_then(Result::ok)
        .unwrap_or_default();
    let sources: Vec<_> = journal
        .iter()
        .map(|e| e.payload["source"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(sources.len(), 2, "{sources:?}");
    assert!(sources[0].starts_with("core-loop_brake-") && sources[0].ends_with(":open"));
    assert!(sources[1].starts_with("core-identity-") && sources[1].ends_with(":open"));
    let state = load(&config).unwrap_or_else(|e| panic!("{e}"));
    assert!(state.outbox.is_empty(), "{:?}", state.outbox);
    assert_eq!(
        state.active.keys().copied().collect::<Vec<_>>(),
        [Kind::Identity, Kind::LoopBrake]
    );
}

/// Its starts are many in an hour, which is alerted by itself: that one, open
/// since before, does not take the reason of a start that is refused later.
#[test]
fn a_refused_opening_says_why_though_the_entry_is_known_to_keep_ending() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let (config, a) = config_in(dir.path(), Some("100:7"));
    let flag = Flag(std::sync::Mutex::new(
        daimon_engine_flag::FlagStore::open(&dir.path().join("flag.sqlite"))
            .unwrap_or_else(|e| panic!("{e}")),
    ));
    unserved(&config, &a, &flag, Kind::EntryEnds, "five starts".into());
    for _ in 0..2 {
        opening_refused(&config, &a, &flag, "projects.json: it cannot be read");
    }
    let told = flag
        .with(|s| s.journal(&ConversationKey::new("100:7")))
        .and_then(Result::ok)
        .unwrap_or_default();
    let texts: Vec<_> = told.iter().map(|e| e.payload["text"].to_string()).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[1].contains("projects.json: it cannot be read"));
}

/// #1989 review: the core holds a conversation after three failures however
/// slowly they came; the incident follows the hold, not the hour.
#[test]
fn a_hold_for_slow_failures_is_an_incident_until_a_turn_completes() {
    let mut state = State::default();
    let t0 = 10 * 3_600_000;
    let mut o = obs(
        S1,
        (0..3)
            .map(|n| turn(n + 1, S1, t0 + n * 40 * MIN, refused()))
            .collect(),
    );
    let now = t0 + 81 * MIN;
    assert!(step(&mut state, &o, now).is_empty());
    o.conversations[0].failures_held = Some(daimon_core::model::LoopPause {
        reason: "3 automatic turns in a row failed".into(),
        at: Timestamp(t0 + 80 * MIN),
        stalled: false,
    });
    assert_eq!(
        step(&mut state, &o, now).keys().collect::<Vec<_>>(),
        [&Kind::TopicTurns]
    );
    // It lasts while held, and past it until a turn completes.
    assert_eq!(step(&mut state, &o, now + 600 * MIN).len(), 1);
    o.conversations[0].failures_held = None;
    assert_eq!(step(&mut state, &o, now + 601 * MIN).len(), 1);
    o.turns.push(turn(4, S1, now + 602 * MIN, completed()));
    assert!(step(&mut state, &o, now + 603 * MIN).is_empty());
}

/// Another version opens one episode, says what to do to operations and ends
/// when they match; with no report since a restart it stays as it is.
#[test]
fn a_version_that_is_not_qualified_is_one_episode() {
    let report =
        |v: &str| json!({ "version": v, "qualified": "2", "requalify": "Record it again." });
    let mut state = State::default();
    let mut at = 1_000;
    let mut look = |state: &mut State, r: Option<&Value>| {
        at += 1_000;
        let found = version(r, state, None).map(|why| (Kind::HarnessVersion, why));
        decide(
            &alerts(),
            &topic(),
            state,
            &found.into_iter().collect(),
            None,
            at,
        );
        state.outbox.len()
    };
    assert_eq!(look(&mut state, None), 0);
    assert_eq!(look(&mut state, Some(&report("2"))), 0);
    assert_eq!(look(&mut state, Some(&report("3"))), 1);
    assert_eq!(look(&mut state, Some(&report("4"))), 1);
    assert_eq!(look(&mut state, None), 1);
    let open = &state.outbox[0].payload;
    let summary = open["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("3 runs, 2 is qualified"), "{open}");
    assert_eq!(open["action"], "Record it again.");
    assert_eq!(person(&state, None), None);
    // The conversation moved to another harness, which reports none: it ends.
    let mut moved = state.clone();
    for open in moved.active.values_mut() {
        open.harness = Some("one".into());
    }
    assert!(version(None, &moved, Some("one")).is_some() && version(None, &moved, None).is_some());
    assert_eq!(version(None, &moved, Some("other")), None);
    assert_eq!(look(&mut state, Some(&report("2"))), 2);
    assert!(state.active.is_empty());
}

/// What refuses a release may be long, with several paths in it. The contract
/// refuses a longer text whole, and the notice would reach nobody.
#[test]
fn a_long_reason_still_gives_an_alert_that_the_contract_takes() {
    let why = format!("core-two did not open:\n{}", "ñ".repeat(600));
    let open = open_payload(&alerts(), "i", Kind::ReleaseRefused, &why, "Rewrite", 1);
    let said = open["summary"].as_str().unwrap_or_default();
    assert_eq!(said.chars().count(), 280);
    assert!(said.contains("core-two did not open: ñ") && said.ends_with('…'));
    let short = open_payload(&alerts(), "i", Kind::ReleaseRefused, "why", "Rewrite", 1);
    assert!(
        short["summary"]
            .as_str()
            .is_some_and(|s| s.ends_with("others: why."))
    );
}

/// While the person has everything paused no step can end the goal's chain:
/// that time is not held against it.
#[test]
fn a_pause_of_everything_does_not_count_towards_the_alert_of_a_goal() {
    let state = State {
        goal: Some(GoalChain {
            revision: 1,
            session: S1.into(),
            first_failure: 900,
            since_ms: 1_000,
        }),
        ..State::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let mut flag = FlagStore::open(&dir.path().join("flag")).unwrap();
    let key = ConversationKey::new(KEY);
    let after = |state: &State, flag: &FlagStore, now| told_after(state, flag, KEY, now, 10 * MIN);
    assert_eq!(after(&state, &flag, 20 * MIN), 10 * MIN);
    // Nobody looked while it stood, and it was ended before its date.
    for (n, since, asks) in [
        (1, 2 * MIN, Some(17 * MIN)),
        (2, 5 * MIN, None),
        (3, 6 * MIN, Some(21 * MIN)),
    ] {
        let asks = asks.map_or(PauseAsk::End, |until| PauseAsk::Stand("100".into(), until));
        flag.decide_pause((since, n), &asks, since).unwrap();
    }
    assert_eq!(after(&state, &flag, 9 * MIN), (10 + 3 + 3) * MIN);
    // The person took this one out: from there its time counts.
    flag.answer_pause("tg:3", &key, (PauseState::Lifted, ""), 8 * MIN)
        .unwrap();
    assert_eq!(after(&state, &flag, 60 * MIN), (10 + 3 + 2) * MIN);
    assert_eq!(after(&State::default(), &flag, 60 * MIN), 10 * MIN);
}

/// An alert outlives a stop of the unit with the place of the entry: whoever
/// needs it gets it once that ends, and not before, or is refused in time.
#[test]
fn the_place_of_the_entry_is_waited_for_and_never_shared() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("flag.sqlite");
    drop(daimon_engine_flag::FlagStore::open(&store).unwrap());
    let key = ConversationKey::new("-1:8");
    let take = |ms| crate::writer_lock(&store, &key, Duration::from_millis(ms));
    let alerting = take(0).unwrap();
    for ms in [0, 300] {
        assert!(take(ms).unwrap_err().contains("one writer only"));
    }
    let over = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(500));
            over.store(true, Ordering::SeqCst);
            drop(alerting);
        });
        let _writer = take(30_000).unwrap();
        assert!(over.load(Ordering::SeqCst));
    });
}
