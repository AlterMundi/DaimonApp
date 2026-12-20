use super::*;

#[test]
fn errors_end_turns_by_what_code_assist_said() {
    let u = json!({ "relay": "upstream", "status": 429, "reset": 5 });
    assert_eq!(
        classify("model unreachable: Error 429, Message: x", Some(&u)),
        End::Quota {
            reset: Some(5),
            worked: false
        }
    );
    assert_eq!(
        classify("model unreachable: Error 429, Message: x", None),
        End::Quota {
            reset: None,
            worked: false
        }
    );
    assert_eq!(classify("Error 503, Message: overloaded", None), End::Busy);
    assert_eq!(classify("Error 401, Message: fake", None), End::Unavailable);
    assert!(matches!(classify("something else", None), End::Failed(_)));
}

#[test]
fn the_harness_limits_are_early_ends() {
    assert_eq!(early("STOP_REASON_UNSPECIFIED"), None);
    assert!(matches!(
        early("STOP_REASON_QUOTA_EXHAUSTED"),
        Some(End::Quota { .. })
    ));
    assert!(matches!(
        early("STOP_REASON_MAX_OUTPUT_TOKENS_EXCEEDED"),
        Some(End::Incomplete(EarlyStop {
            can_continue: true,
            ..
        }))
    ));
}

#[test]
fn new_ids_look_like_localharness_ids() {
    let (a, b) = (new_id(), new_id());
    assert_eq!(a.len(), 32);
    assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a, b);
}

/// A session whose localharness is `cat` into a file: what it was sent.
fn wired(generation: u64) -> (Session, PathBuf) {
    let dir = std::env::temp_dir().join(format!("agy-sdk-session-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = Session {
        native: "cid".into(),
        ..Session::default()
    };
    let sent = rewire(&mut s, &dir, generation);
    (s, sent)
}

/// A new localharness process (the next generation) for this session.
fn rewire(s: &mut Session, dir: &Path, generation: u64) -> PathBuf {
    let sent = dir.join(format!("sent-{generation}.jsonl"));
    let (tx, _rx) = std::sync::mpsc::channel();
    let cat = format!("exec /bin/cat > '{}'", sent.display());
    let p = Proc::spawn(
        "/bin/sh",
        &["-c".into(), cat],
        &[],
        dir,
        &dir.join("err.log"),
        tx,
        generation,
        false,
    )
    .unwrap();
    if let Some(mut old) = s.proc.replace(p) {
        old.finish(2_000);
    }
    sent
}

/// Everything the session wrote to localharness.
fn written(s: &mut Session, sent: &Path) -> Vec<Value> {
    if let Some(mut p) = s.proc.take() {
        p.finish(2_000);
    }
    std::fs::read_to_string(sent)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn user_step(index: u64, text: &str) -> Value {
    json!({ "trajectoryId": "cid", "stepIndex": index, "state": "STATE_DONE",
            "source": "SOURCE_USER", "target": "TARGET_MODEL", "text": text })
}

/// No answer to any steer.
const NONE: Vec<(String, SteerAnswer)> = Vec::new();

fn acks(out: &[Native]) -> Vec<(String, SteerAnswer)> {
    out.iter()
        .filter_map(|n| match n {
            Native::SteerAck { attempt, answer } => Some((attempt.to_string(), *answer)),
            _ => None,
        })
        .collect()
}

fn echoed(out: &[Native]) -> bool {
    out.iter().any(|n| matches!(n, Native::Echoed))
}

/// Review #1796 (3) 1: two steers after the prompt's echo, the first lost
/// by localharness. The step of the second is the second's, never the
/// first's: the first was passed over, and the second is the one taken.
#[test]
fn a_steer_is_answered_by_its_own_step_only() {
    let (mut s, _sent) = wired(1);
    s.submit("the prompt").unwrap();
    assert!(echoed(&s.step_update(&user_step(0, "the prompt"))));
    let (a, b) = (AttemptId::new("a-1"), AttemptId::new("a-2"));
    s.steer(&a, "first steer").unwrap();
    s.steer(&b, "second steer").unwrap();
    let out = s.step_update(&user_step(1, "second steer"));
    assert_eq!(
        acks(&out),
        vec![
            ("a-1".into(), SteerAnswer::Declined),
            ("a-2".into(), SteerAnswer::Joined)
        ]
    );
    // A step of nobody's steer answers none (nor does a repeat of one).
    s.steer(&a, "third steer").unwrap();
    assert_eq!(acks(&s.step_update(&user_step(2, "something else"))), NONE);
    assert_eq!(acks(&s.step_update(&user_step(1, "second steer"))), NONE);
    assert_eq!(
        acks(&s.step_update(&user_step(3, "third steer"))),
        vec![("a-1".into(), SteerAnswer::Joined)]
    );
}

/// Review #1796 (3) 1: equal texts cannot be told apart in localharness's
/// steps, so a second unanswered steer with the same text is not written.
#[test]
fn an_equal_unanswered_steer_is_refused() {
    let (mut s, sent) = wired(1);
    s.submit("the prompt").unwrap();
    s.step_update(&user_step(0, "the prompt"));
    s.steer(&AttemptId::new("a-1"), "same words").unwrap();
    assert!(s.steer(&AttemptId::new("a-2"), "same words").is_err());
    assert_eq!(
        acks(&s.step_update(&user_step(1, "same words"))),
        vec![("a-1".into(), SteerAnswer::Joined)]
    );
    // Answered, the text is free again.
    s.steer(&AttemptId::new("a-3"), "same words").unwrap();
    let inputs = written(&mut s, &sent)
        .iter()
        .filter(|v| v.get("userInput").is_some())
        .count();
    assert_eq!(inputs, 3, "the prompt, a-1 and a-3");
}

/// Review #1796 (3) 2: after a Stop no tool is authorized, neither by a
/// confirmation, nor by the `PRE_TOOL` hook, nor by an answer the kit gives
/// for a hook asked before the Stop.
#[test]
fn nothing_is_authorized_after_a_stop() {
    let (mut s, sent) = wired(1);
    s.submit("the prompt").unwrap();
    s.step_update(&user_step(0, "the prompt"));
    let asked = s.hook(
        &json!({ "requestId": "before", "type": "LIFECYCLE_HOOK_PRE_TOOL",
                                "preToolArgs": { "trajectoryId": "cid", "stepIndex": 1 } }),
    );
    assert!(asked.iter().any(|n| matches!(n, Native::ToolAsk { .. })));
    s.interrupt();
    s.step_update(
        &json!({ "trajectoryId": "cid", "stepIndex": 2, "state": "STATE_WAITING_FOR_USER",
                           "source": "SOURCE_MODEL", "target": "TARGET_ENVIRONMENT",
                           "runCommand": {}, "toolConfirmationRequest": {} }),
    );
    let after = s.hook(
        &json!({ "requestId": "after", "type": "LIFECYCLE_HOOK_PRE_TOOL",
                                "preToolArgs": { "trajectoryId": "cid", "stepIndex": 3 } }),
    );
    assert!(!after.iter().any(|n| matches!(n, Native::ToolAsk { .. })));
    s.answer_tool("before", None);
    let w = written(&mut s, &sent);
    let at = w.iter().position(|v| v["haltRequest"] == true).unwrap();
    let confirmation = &w[at + 1..]
        .iter()
        .find(|v| v.get("toolConfirmation").is_some())
        .unwrap()["toolConfirmation"];
    assert_eq!(confirmation["accepted"], false);
    assert_eq!(confirmation["stepIndex"], 2);
    let decisions: Vec<(&str, &str)> = w[at + 1..]
        .iter()
        .filter_map(|v| {
            let r = v.get("callHookResponse")?;
            Some((
                r["requestId"].as_str()?,
                r["preToolResult"]["decision"].as_str()?,
            ))
        })
        .collect();
    assert_eq!(decisions, vec![("after", "DENY"), ("before", "DENY")]);
    assert!(!w.iter().any(|v| v["toolConfirmation"]["accepted"] == true));
}

/// Review #1796 (4): after a Stop no trajectory is authorized — the main
/// one nor a subagent's. Before the Stop a subagent's tool is not held.
#[test]
fn no_trajectory_is_authorized_after_a_stop() {
    let (mut s, sent) = wired(1);
    s.submit("the prompt").unwrap();
    s.step_update(&user_step(0, "the prompt"));
    let before = s.hook(
        &json!({ "requestId": "sub-before", "type": "LIFECYCLE_HOOK_PRE_TOOL",
                 "preToolArgs": { "trajectoryId": "sub", "stepIndex": 1 } }),
    );
    assert!(before.is_empty());
    s.interrupt();
    let main = s.hook(
        &json!({ "requestId": "main", "type": "LIFECYCLE_HOOK_PRE_TOOL",
                 "preToolArgs": { "trajectoryId": "cid", "stepIndex": 2 } }),
    );
    let sub = s.hook(
        &json!({ "requestId": "sub", "type": "LIFECYCLE_HOOK_PRE_TOOL",
                 "preToolArgs": { "trajectoryId": "sub", "stepIndex": 2 } }),
    );
    assert!(
        !main
            .iter()
            .chain(&sub)
            .any(|n| matches!(n, Native::ToolAsk { .. }))
    );
    let decisions: Vec<(String, String)> = written(&mut s, &sent)
        .iter()
        .filter_map(|v| {
            let r = v.get("callHookResponse")?;
            Some((
                r["requestId"].as_str()?.to_string(),
                r["preToolResult"]["decision"].as_str()?.to_string(),
            ))
        })
        .collect();
    let d = |a: &str, b: &str| (a.to_string(), b.to_string());
    assert_eq!(
        decisions,
        vec![
            d("sub-before", "ALLOW"),
            d("main", "DENY"),
            d("sub", "DENY")
        ]
    );
}

/// Review #1796 (3) 3: a new localharness process of the same trajectory
/// may number its steps from the same index; its steps are new (the
/// prompt's echo is not swallowed). Within one process a repeated step is
/// still one step.
#[test]
fn a_new_process_numbers_its_own_steps() {
    let (mut s, _sent) = wired(1);
    s.submit("first").unwrap();
    assert!(echoed(&s.step_update(&user_step(1, "first"))));
    s.steer(&AttemptId::new("a-1"), "more").unwrap();
    assert_eq!(acks(&s.step_update(&user_step(2, "more"))).len(), 1);
    s.steer(&AttemptId::new("a-2"), "more").unwrap();
    assert!(
        acks(&s.step_update(&user_step(2, "more"))).is_empty(),
        "a repeated step of the same process"
    );
    let tmp = std::env::temp_dir().join(format!("agy-sdk-session-{}", new_id()));
    std::fs::create_dir_all(&tmp).unwrap();
    rewire(&mut s, &tmp, 2);
    s.submit("second").unwrap();
    assert!(
        echoed(&s.step_update(&user_step(1, "second"))),
        "the new process's echo at an index seen before"
    );
}

/// A subagent's stop is its own: allowed at once, never the core's goal
/// continuation nor the first-words continuation. The main agent's stop
/// still goes to the core.
#[test]
fn a_subagent_stops_on_its_own_and_the_main_agent_asks_the_core() {
    let (mut s, sent) = wired(1);
    s.submit("the prompt").unwrap();
    s.step_update(&user_step(0, "the prompt"));
    let sub = s.hook(
        &json!({ "requestId": "sub-stop", "type": "LIFECYCLE_HOOK_STOP",
                              "stopArgs": { "trajectoryId": "sub", "responseText": "done" } }),
    );
    assert!(sub.is_empty());
    let main = s.hook(
        &json!({ "requestId": "main-stop", "type": "LIFECYCLE_HOOK_STOP",
                               "stopArgs": { "trajectoryId": "cid", "responseText": "done" } }),
    );
    assert!(
        main.iter()
            .any(|n| matches!(n, Native::StopHook(t) if t == "main-stop"))
    );
    let replies: Vec<(String, String)> = written(&mut s, &sent)
        .iter()
        .filter_map(|v| {
            let r = v.get("callHookResponse")?;
            Some((
                r["requestId"].as_str()?.to_string(),
                r["stopResult"]["decision"].as_str()?.to_string(),
            ))
        })
        .collect();
    assert_eq!(
        replies,
        vec![("sub-stop".to_string(), "ALLOW_STOP".to_string())]
    );
}

/// A subagent waiting for a confirmation is answered (it would wait for
/// ever), by the same rule as the main agent: accepted within a turn that
/// is not being stopped.
#[test]
fn a_subagent_waiting_for_a_confirmation_is_answered() {
    let (mut s, sent) = wired(1);
    s.submit("the prompt").unwrap();
    s.step_update(&user_step(0, "the prompt"));
    let out = s.step_update(&json!({ "trajectoryId": "sub", "parentTrajectoryId": "cid",
        "stepIndex": 3, "state": "STATE_WAITING_FOR_USER", "source": "SOURCE_MODEL",
        "runCommand": {}, "toolConfirmationRequest": {} }));
    assert!(matches!(out.as_slice(), [Native::Busy]));
    s.interrupt();
    s.step_update(&json!({ "trajectoryId": "sub", "parentTrajectoryId": "cid",
        "stepIndex": 4, "state": "STATE_WAITING_FOR_USER", "source": "SOURCE_MODEL",
        "runCommand": {}, "toolConfirmationRequest": {} }));
    let c: Vec<(u64, bool)> = written(&mut s, &sent)
        .iter()
        .filter_map(|v| {
            let c = v.get("toolConfirmation")?;
            Some((c["stepIndex"].as_u64()?, c["accepted"].as_bool()?))
        })
        .collect();
    assert_eq!(c, vec![(3, true), (4, false)]);
}

/// A specialist's model refusing (Claude's third-party quota, say) is the
/// specialist's failure: the main turn's end is not decided by it.
#[test]
fn a_specialists_refusal_does_not_end_the_main_turn_as_quota() {
    let (mut s, _sent) = wired(1);
    s.model = "gemini-4-carbon-high".into();
    s.submit("the prompt").unwrap();
    s.step_update(&user_step(0, "the prompt"));
    s.upstream_seen(
        &json!({ "relay": "upstream", "status": 429, "model": "claude-opus-5-5-high", "reset": 9 }),
    );
    assert!(s.upstream.is_none());
    s.upstream_seen(
        &json!({ "relay": "upstream", "status": 429, "model": "gemini-4-carbon-high", "reset": 9 }),
    );
    assert!(s.upstream.is_some());
}
