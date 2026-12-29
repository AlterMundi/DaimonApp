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
    // Only what the bridge says that it dropped was not sent, whatever the text.
    let e = "Error 400, Message: no, Status: BRIDGE, Details: []";
    let dropped = json!({ "relay": "upstream", "status": 400, "not_sent": "too large" });
    let remote = json!({ "relay": "upstream", "status": 400, "message": "" });
    let refused = End::Refused("too large".into());
    assert_eq!(classify(e, Some(&dropped)), refused);
    assert!(matches!(classify(e, Some(&remote)), End::Failed(_)));
    assert!(matches!(classify(e, None), End::Failed(_)));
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

/// A folder that goes with the test, also when it fails.
fn folder() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("agy-sdk-session-")
        .tempdir()
        .unwrap()
}

/// What `wired` was sent, and the folder it is in.
struct Sent(PathBuf, #[allow(dead_code)] tempfile::TempDir);

impl std::ops::Deref for Sent {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

/// A session whose localharness is `cat` into a file: what it was sent.
fn wired(generation: u64) -> (Session, Sent) {
    let dir = folder();
    let mut s = Session {
        native: "cid".into(),
        ..Session::default()
    };
    let sent = rewire(&mut s, dir.path(), generation);
    (s, Sent(sent, dir))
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

/// Two tools of one message of the model are one step for the first words:
/// 0.1.24 numbers them one after the other, and gives the message a number.
#[test]
fn the_tools_of_one_message_are_one_step() {
    let (mut s, _sent) = wired(1);
    s.submit("the prompt").unwrap();
    s.step_update(&user_step(0, "the prompt"));
    let mut step = |n: u64| {
        let asked = s.hook(
            &json!({ "requestId": "r", "type": "LIFECYCLE_HOOK_PRE_TOOL",
                                    "preToolArgs": { "trajectoryId": "cid", "stepIndex": n } }),
        );
        asked.into_iter().find_map(|a| match a {
            Native::ToolAsk { step, .. } => step,
            _ => None,
        })
    };
    let first = step(2);
    assert!(first.is_some());
    assert_eq!(step(3), first);
    assert_eq!(step(4), first);
    let second = step(6);
    assert_ne!(second, first);
    assert_eq!(step(7), second);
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
    let tmp = folder();
    rewire(&mut s, tmp.path(), 2);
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

fn pre_tool(s: &mut Session, id: &str, trajectory: &str, step: u64) -> Vec<Native> {
    s.hook(&json!({ "requestId": id, "type": "LIFECYCLE_HOOK_PRE_TOOL",
                    "preToolArgs": { "trajectoryId": trajectory, "stepIndex": step } }))
}

fn asks(out: &[Native]) -> bool {
    out.iter().any(|n| matches!(n, Native::ToolAsk { .. }))
}

/// The pre-tool decisions written, in order, by request.
fn decisions(w: &[Value]) -> Vec<(String, String)> {
    w.iter()
        .filter_map(|v| {
            let r = v.get("callHookResponse")?;
            Some((
                r["requestId"].as_str()?.to_string(),
                r["preToolResult"]["decision"].as_str()?.to_string(),
            ))
        })
        .collect()
}

fn d(a: &str, b: &str) -> (String, String) {
    (a.to_string(), b.to_string())
}

/// Round 10 (the reviewer's scenario): prompt, echo, Stop, and the main
/// trajectory's `STATE_CANCELLED` ends the turn. Late work then, with no new
/// prompt, is refused on every trajectory: the main one (never handed to
/// the kit, whose answer outside a turn is to allow) and a child.
#[test]
fn late_work_after_a_stop_resolved_is_refused_on_every_trajectory() {
    let (mut s, sent) = wired(1);
    s.submit("the prompt").unwrap();
    assert!(echoed(&s.step_update(&user_step(0, "the prompt"))));
    s.interrupt();
    let out = s.trajectory(&json!({ "trajectoryId": "cid", "state": "STATE_CANCELLED" }));
    assert!(matches!(out.last(), Some(Native::Ended(End::Interrupted))));
    assert!(s.prompt.is_none());
    assert!(!asks(&pre_tool(&mut s, "late-main", "cid", 5)));
    assert!(!asks(&pre_tool(&mut s, "late-child", "child", 1)));
    // A hook the kit answers late (asked before) cannot allow it either.
    s.answer_tool("kit-late", None);
    s.step_update(
        &json!({ "trajectoryId": "child", "parentTrajectoryId": "cid",
        "stepIndex": 2, "state": "STATE_WAITING_FOR_USER", "source": "SOURCE_MODEL",
        "runCommand": {}, "toolConfirmationRequest": {} }),
    );
    let w = written(&mut s, &sent);
    assert_eq!(
        decisions(&w),
        vec![
            d("late-main", "DENY"),
            d("late-child", "DENY"),
            d("kit-late", "DENY")
        ]
    );
    assert!(!w.iter().any(|v| v["toolConfirmation"]["accepted"] == true));
}

/// Round 10: an idle Stop (no turn to halt, and a core that may not even
/// tell the adapter), then a restart of localharness: nothing runs on any
/// trajectory until the core commits a fresh prompt, which is allowed again.
#[test]
fn an_idle_stop_holds_across_a_restart_until_a_fresh_prompt() {
    let dir = folder();
    let mut s = Session {
        native: "cid".into(),
        ..Session::default()
    };
    let sent = rewire(&mut s, dir.path(), 1);
    // Idle, never told: a native wake-up has no turn of the core.
    assert!(!asks(&pre_tool(&mut s, "idle-main", "cid", 1)));
    assert!(!asks(&pre_tool(&mut s, "idle-child", "child", 1)));
    // The idle Stop: nothing to halt.
    s.interrupt();
    assert!(!asks(&pre_tool(&mut s, "stopped-main", "cid", 2)));
    let w = written(&mut s, &sent);
    assert!(!w.iter().any(|v| v.get("haltRequest").is_some()));
    assert_eq!(
        decisions(&w),
        vec![
            d("idle-main", "DENY"),
            d("idle-child", "DENY"),
            d("stopped-main", "DENY")
        ]
    );
    // A restart keeps the Stop.
    let sent = rewire(&mut s, dir.path(), 2);
    assert!(!asks(&pre_tool(&mut s, "restarted-child", "child", 1)));
    s.step_update(&json!({ "trajectoryId": "cid", "stepIndex": 3,
        "state": "STATE_WAITING_FOR_USER", "source": "SOURCE_MODEL",
        "runCommand": {}, "toolConfirmationRequest": {} }));
    // The core's fresh prompt authorizes its turn again.
    s.submit("a fresh prompt").unwrap();
    assert!(echoed(&s.step_update(&user_step(4, "a fresh prompt"))));
    assert!(asks(&pre_tool(&mut s, "fresh-main", "cid", 5)));
    s.answer_tool("fresh-main", None);
    assert!(!asks(&pre_tool(&mut s, "fresh-child", "child", 2)));
    let w = written(&mut s, &sent);
    assert_eq!(
        decisions(&w),
        vec![
            d("restarted-child", "DENY"),
            d("fresh-main", "ALLOW"),
            d("fresh-child", "ALLOW")
        ]
    );
    let c: Vec<bool> = w
        .iter()
        .filter_map(|v| v["toolConfirmation"]["accepted"].as_bool())
        .collect();
    assert_eq!(c, vec![false]);
}

/// Round 10: a turn that completed leaves nothing authorized behind it: a
/// subagent still working, or a wake-up, is refused.
#[test]
fn nothing_runs_after_a_turn_completed() {
    let (mut s, sent) = wired(1);
    s.submit("the prompt").unwrap();
    s.step_update(&user_step(0, "the prompt"));
    let out = s.trajectory(&json!({ "trajectoryId": "cid", "state": "STATE_FULLY_IDLE" }));
    assert!(matches!(out.last(), Some(Native::Ended(End::Completed))));
    assert!(!asks(&pre_tool(&mut s, "after-main", "cid", 3)));
    assert!(!asks(&pre_tool(&mut s, "after-child", "child", 3)));
    assert_eq!(
        decisions(&written(&mut s, &sent)),
        vec![d("after-main", "DENY"), d("after-child", "DENY")]
    );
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
    assert!(s.main_upstream("Error 429, Message: x").is_none());
    s.upstream_seen(
        &json!({ "relay": "upstream", "status": 429, "model": "gemini-4-carbon-high", "reset": 9 }),
    );
    assert!(s.main_upstream("Error 429, Message: x").is_some());
}

/// Round 10: a specialist on the main agent's own model. Its refusals are
/// taken by its trajectory's failure (once, with the retries before it), so
/// the main agent's later failure of another kind is not called a quota.
#[test]
fn a_same_model_specialists_refusal_is_attributed_to_its_trajectory() {
    let (mut s, _sent) = wired(1);
    s.model = "gemini-3-flash".into();
    s.submit("the prompt").unwrap();
    s.step_update(&user_step(0, "the prompt"));
    let refusal =
        json!({ "relay": "upstream", "status": 429, "model": "gemini-3-flash", "reset": 9 });
    for _ in 0..3 {
        s.upstream_seen(&refusal);
    }
    let failed = json!({ "trajectoryId": "spec", "parentTrajectoryId": "cid", "stepIndex": 4,
        "state": "STATE_ERROR", "source": "SOURCE_SYSTEM",
        "errorMessage": "model unreachable: Error 429, Message: quota" });
    assert!(matches!(s.step_update(&failed).as_slice(), [Native::Busy]));
    // Told again (its stop, its state): still one failure.
    s.hook(
        &json!({ "requestId": "spec-stop", "type": "LIFECYCLE_HOOK_STOP",
        "stopArgs": { "trajectoryId": "spec",
                      "errorMessage": "model unreachable: Error 429, Message: quota" } }),
    );
    assert!(s.failures.is_empty());
    assert!(s.main_upstream("something broke").is_none());
    // The main agent's own refusal still decides its end.
    s.upstream_seen(&refusal);
    s.step_update(
        &json!({ "trajectoryId": "cid", "stepIndex": 6, "state": "STATE_ERROR",
        "source": "SOURCE_SYSTEM", "errorMessage": "model unreachable: Error 429, Message: q" }),
    );
    let out = s.trajectory(&json!({ "trajectoryId": "cid", "state": "STATE_FULLY_IDLE" }));
    assert!(matches!(
        out.last(),
        Some(Native::Ended(End::Quota { reset: Some(9), .. }))
    ));
}

/// Round 10: the status the main agent's error names wins over a refusal of
/// another status the bridge saw.
#[test]
fn the_main_error_s_own_status_chooses_its_refusal() {
    let (mut s, _sent) = wired(1);
    s.model = "gemini-3-flash".into();
    s.submit("the prompt").unwrap();
    s.upstream_seen(&json!({ "relay": "upstream", "status": 429, "model": "gemini-3-flash" }));
    assert!(s.main_upstream("Error 503, Message: overloaded").is_none());
    s.step_update(
        &json!({ "trajectoryId": "cid", "stepIndex": 2, "state": "STATE_ERROR",
        "source": "SOURCE_SYSTEM", "errorMessage": "Error 503, Message: overloaded" }),
    );
    let out = s.trajectory(&json!({ "trajectoryId": "cid", "state": "STATE_FULLY_IDLE" }));
    assert!(matches!(out.last(), Some(Native::Ended(End::Busy))));
}

/// As localharness 0.1.24 tells them: a kill of a task that had ended, and a
/// model call that it tries again. Only the turn that ends on one fails.
#[test]
fn an_error_that_the_model_answers_after_does_not_end_the_turn() {
    let killed = ("SOURCE_MODEL", "cannot kill task: task is not running");
    let retried = ("SOURCE_SYSTEM", "Encountered retryable error");
    for (source, error) in [killed, retried] {
        for (answered, told) in [(true, ""), (false, ""), (true, "Error 503, Message: x")] {
            let (mut s, _sent) = wired(1);
            s.submit("the prompt").unwrap();
            s.step_update(&user_step(0, "the prompt"));
            let step = |n: u64, state: &str, source: &str, text: &str| {
                json!({ "trajectoryId": "cid", "stepIndex": n, "state": state, "source": source,
                        "target": "TARGET_USER", "text": text, "errorMessage": "" })
            };
            let mut failed = step(1, "STATE_ERROR", source, error);
            failed["errorMessage"] = json!(error);
            let mut out = s.step_update(&failed);
            out.extend(command(&mut s, 2, "STATE_ACTIVE"));
            out.extend(command(&mut s, 2, "STATE_DONE"));
            if answered {
                out.extend(s.step_update(&step(3, "STATE_DONE", "SOURCE_MODEL", "the answer")));
            }
            out.extend(s.trajectory(
                &json!({ "trajectoryId": "cid", "state": "STATE_FULLY_IDLE", "error": told }),
            ));
            let parts = out.iter().filter(|n| matches!(n, Native::Part(_)));
            assert_eq!(parts.count(), usize::from(answered));
            let Some(Native::Ended(end)) = out.last() else {
                panic!("no end: {out:?}")
            };
            match (answered, told) {
                (true, "") => assert_eq!(*end, End::Completed),
                (false, _) => assert_eq!(*end, End::Failed(error.into())),
                _ => assert_eq!(*end, End::Busy),
            }
        }
    }
}

/// What the model had said before the error, told again, is no answer to it.
#[test]
fn a_repeated_step_does_not_clear_an_error() {
    let step = |state: &str, text: &str| {
        json!({ "trajectoryId": "cid", "stepIndex": 1, "state": state, "source": "SOURCE_MODEL",
                "target": "TARGET_USER", "text": text })
    };
    let failed = json!({ "trajectoryId": "cid", "stepIndex": 2, "state": "STATE_ERROR",
        "source": "SOURCE_SYSTEM", "errorMessage": "real failure" });
    for (before, after, end) in [
        ("STATE_DONE", "first", End::Failed("real failure".into())),
        ("STATE_ACTIVE", "first", End::Failed("real failure".into())),
        ("STATE_ACTIVE", "first and more", End::Completed),
    ] {
        let (mut s, _sent) = wired(1);
        s.submit("the prompt").unwrap();
        s.step_update(&user_step(0, "the prompt"));
        s.step_update(&step(before, "first"));
        s.step_update(&failed);
        s.step_update(&step("STATE_DONE", after));
        let out = s.trajectory(&json!({ "trajectoryId": "cid", "state": "STATE_FULLY_IDLE" }));
        assert!(
            matches!(out.last(), Some(Native::Ended(e)) if *e == end),
            "{before} {after}: {out:?}"
        );
    }
}

/// As localharness 0.1.24 tells a compaction, seen live: a step of its own,
/// active and then done. It is one, once; a subagent's is none of ours.
#[test]
fn a_compaction_is_told_once_when_it_is_done() {
    let (mut s, _sent) = wired(1);
    let step = |of: &str, state: &str| {
        json!({ "cascadeId": "cid", "trajectoryId": of, "stepIndex": 4, "state": state,
                "source": "SOURCE_SYSTEM", "target": "TARGET_USER",
                "text": "Context compaction", "compaction": {} })
    };
    let mut told = |of: &str, state: &str| {
        let out = s.step_update(&step(of, state));
        out.iter()
            .filter(|n| matches!(n, Native::Compacted))
            .count()
    };
    assert_eq!(told("cid", "STATE_ACTIVE"), 0);
    assert_eq!(told("other", "STATE_DONE"), 0);
    assert_eq!(told("cid", "STATE_ERROR"), 0);
    assert_eq!(told("cid", "STATE_DONE"), 1);
    assert_eq!(told("cid", "STATE_DONE"), 0);
}

#[test]
fn the_owners_list_can_name_this_harness() {
    let named = daimon_adapter_kit::Backend::listed_as(&crate::AgySdk::default(), "sdk");
    assert!(daimon_adapter_kit::HARNESSES.contains(&named));
}

/// The main trajectory (`cid`) or a subagent of it, in this state.
fn at(s: &mut Session, id: &str, state: &str) -> Vec<Native> {
    let parent = if id == "cid" { "" } else { "cid" };
    s.trajectory(&json!({ "trajectoryId": id, "parentTrajectoryId": parent,
                          "state": format!("STATE_{state}") }))
}

/// A command's step.
fn command(s: &mut Session, index: u64, state: &str) -> Vec<Native> {
    s.step_update(&json!({ "trajectoryId": "cid", "stepIndex": index,
        "state": format!("STATE_{state}"), "source": "SOURCE_MODEL",
        "target": "TARGET_ENVIRONMENT",
        "runCommand": { "commandLine": "make\nmore", "exitCode": 0 } }))
}

/// What localharness gives the model by itself.
fn message(s: &mut Session, index: u64, sender: &str, content: &str) -> Vec<Native> {
    let text = format!("[Message] timestamp=T sender={sender} priority=P content={content}");
    s.step_update(
        &json!({ "trajectoryId": "cid", "stepIndex": index, "state": "STATE_DONE",
                           "source": "SOURCE_SYSTEM", "target": "TARGET_MODEL", "text": text }),
    )
}

fn finished(s: &mut Session, index: u64, task: u64) -> Vec<Native> {
    let sender = format!("cid/task-{task}");
    let content = format!("Task id \"{sender}\" finished with result:\n\ndone");
    message(s, index, &sender, &content)
}

/// What the kit is told of the work in the background, and of the runs.
fn work(out: &[Native]) -> Vec<String> {
    out.iter()
        .filter_map(|n| match n {
            Native::Background(tasks) => Some(format!("behind {}", tasks.len())),
            Native::TaskEnded { ended, tasks, .. } => Some(format!(
                "{} {}{}, {} left",
                ended.task,
                ended.status.as_deref().unwrap_or("?"),
                if ended.untold { " untold" } else { "" },
                tasks.len()
            )),
            Native::Woken(of) => Some(format!("woken by {}", of.as_deref().unwrap_or("?"))),
            Native::Told(_) => Some("told".into()),
            Native::Own => Some("own".into()),
            Native::StopHook(token) => Some(format!("asks at {token}")),
            Native::Ended(end) => Some(format!("{end:?}")),
            Native::Gone => Some("gone".into()),
            _ => None,
        })
        .collect()
}

/// A turn that left a command in the background and is over.
fn left_behind() -> (Session, Sent) {
    let (mut s, sent) = wired(1);
    at(&mut s, "cid", "RUNNING");
    s.submit("go").unwrap();
    s.step_update(&user_step(0, "go"));
    command(&mut s, 1, "ACTIVE");
    let out = at(&mut s, "cid", "WAITING_FOR_TASKS");
    assert_eq!(work(&out), ["behind 1", "asks at waiting", "Completed"]);
    (s, sent)
}

/// The turn ends where localharness waits for what it left, which the core
/// is told of; the end of that is told once, by the step's own turn, and
/// opens a run that localharness gives it to the model in (0.1.24).
#[test]
fn a_task_ends_after_its_turn_and_wakes_the_agent() {
    let (mut s, _sent) = left_behind();
    command(&mut s, 1, "ACTIVE"); // more of its output
    let runs = s.runs(); // a command is no turn, and is named
    assert!(runs.works.is_none() && runs.background == ["make…"]);
    let out = command(&mut s, 1, "DONE");
    let of = match &out[0] {
        Native::Woken(Some(of)) => of.clone(),
        n => panic!("{n:?}"),
    };
    assert_eq!(
        work(&out),
        [format!("woken by {of}").as_str(), "make… completed, 0 left"]
    );
    assert_eq!(work(&at(&mut s, "cid", "RUNNING")), ["own"]);
    assert_eq!(work(&finished(&mut s, 2, 9)), ["told"]);
    assert!(work(&finished(&mut s, 2, 9)).is_empty(), "told twice");
    s.stop_open = true;
    let out = at(&mut s, "cid", "FULLY_IDLE");
    assert_eq!(work(&out), ["behind 0", "Completed"]);
    assert_eq!(s.runs().works, None);
}

/// What goes on and is not known to be a command is work, which a Stop ends.
#[test]
fn a_workflow_behind_is_work() {
    let (mut s, _sent) = wired(1);
    s.submit("go").unwrap();
    s.step_update(&user_step(0, "go"));
    s.step_update(
        &json!({ "trajectoryId": "cid", "stepIndex": 1, "state": "STATE_ACTIVE",
        "source": "SOURCE_MODEL", "target": "TARGET_ENVIRONMENT", "runWorkflow": {} }),
    );
    at(&mut s, "cid", "WAITING_FOR_TASKS");
    let runs = s.runs();
    assert!(runs.works.is_some_and(|w| w.contains("task")) && runs.background.is_empty());
}

/// Of two tasks, the end of the first leaves the agent waiting for the other.
#[test]
fn it_waits_again_for_the_task_that_is_left() {
    let (mut s, _sent) = wired(1);
    s.submit("go").unwrap();
    s.step_update(&user_step(0, "go"));
    command(&mut s, 1, "ACTIVE");
    command(&mut s, 2, "ACTIVE");
    at(&mut s, "cid", "WAITING_FOR_TASKS");
    assert_eq!(
        work(&command(&mut s, 2, "DONE"))[1],
        "make… completed, 1 left"
    );
    at(&mut s, "cid", "RUNNING");
    assert_eq!(work(&finished(&mut s, 3, 2)), ["told"]);
    let out = at(&mut s, "cid", "WAITING_FOR_TASKS");
    assert_eq!(work(&out)[0], "behind 1");
    assert_eq!(
        work(&command(&mut s, 1, "DONE"))[1],
        "make… completed, 0 left"
    );
}

/// The end of a task that comes in a later turn is of the turn that left it,
/// and a message does not end the task.
#[test]
fn a_message_does_not_end_what_is_behind() {
    let (mut s, _sent) = left_behind();
    s.submit("meanwhile").unwrap();
    at(&mut s, "cid", "RUNNING");
    assert!(echoed(&s.step_update(&user_step(2, "meanwhile"))));
    let out = at(&mut s, "cid", "WAITING_FOR_TASKS");
    assert_eq!(work(&out), ["behind 1", "asks at waiting", "Completed"]);
}

/// A prompt sent while a run of its own ends is not in that run: the end of
/// it does not end the prompt, which runs next.
#[test]
fn a_prompt_sent_during_a_run_of_its_own_runs_next() {
    let (mut s, _sent) = left_behind();
    command(&mut s, 1, "DONE");
    at(&mut s, "cid", "RUNNING");
    finished(&mut s, 2, 1);
    s.submit("next").unwrap();
    let out = at(&mut s, "cid", "FULLY_IDLE");
    assert_eq!(work(&out), ["behind 0", "Completed"]);
    assert!(s.prompt.is_some());
    at(&mut s, "cid", "RUNNING");
    assert!(echoed(&s.step_update(&user_step(3, "next"))));
    let out = at(&mut s, "cid", "FULLY_IDLE");
    assert_eq!(work(&out), ["behind 0", "Completed"]);
    assert!(s.prompt.is_none());
}

/// A subagent goes on after the turn that started it, and its end wakes the
/// main agent.
#[test]
fn a_subagent_ends_after_its_turn_and_wakes_the_agent() {
    let (mut s, _sent) = wired(1);
    s.submit("go").unwrap();
    at(&mut s, "cid", "RUNNING");
    s.step_update(&user_step(0, "go"));
    let started = json!({ "trajectoryId": "cid", "stepIndex": 1, "state": "STATE_DONE",
        "source": "SOURCE_MODEL", "target": "TARGET_ENVIRONMENT", "invokeSubagent": {} });
    s.step_update(&started);
    at(&mut s, "child", "RUNNING");
    assert!(s.runs().works.is_some_and(|w| w.contains("subagent")));
    let out = at(&mut s, "cid", "WAITING_FOR_SUBAGENTS");
    assert_eq!(work(&out), ["behind 1", "asks at waiting", "Completed"]);
    assert!(s.gate().is_none(), "its tools were refused");
    at(&mut s, "cid", "RUNNING");
    let out = work(&at(&mut s, "child", "FULLY_IDLE"));
    assert!(
        out[0].starts_with("woken by ") && out[0] != "woken by ?",
        "{out:?}"
    );
    assert_eq!(out[1], "subagent child completed, 0 left");
    let out = message(
        &mut s,
        2,
        "child",
        "Subagent child has gone idle. It said: done",
    );
    assert_eq!(work(&out), ["told"]);
    at(&mut s, "cid", "FULLY_IDLE");
    assert_eq!(s.runs().works, None);
}

/// A Stop reaches what is behind: localharness ends it and says nothing of
/// each, so the core is told here, once.
#[test]
fn a_stop_ends_what_is_behind() {
    let (mut s, sent) = left_behind();
    s.interrupt();
    let out = at(&mut s, "cid", "FULLY_IDLE");
    assert_eq!(work(&out), ["make… stopped untold, 0 left", "Interrupted"]);
    assert_eq!(s.runs().works, None);
    assert!(s.gate().is_some());
    assert_eq!(written(&mut s, &sent).last().unwrap()["haltRequest"], true);
}

/// What ended with its process is told by nobody else.
#[test]
fn a_task_that_ended_with_its_process_is_told() {
    let (mut s, _sent) = left_behind();
    let out = s.exited(1);
    assert_eq!(
        work(&out),
        ["make… ended with its process untold, 0 left", "gone"]
    );
    assert!(s.lost().is_empty());
}

/// A session resumed after its process was killed says that it waits for
/// ever, for a command that ended with it: nothing runs.
#[test]
fn a_wait_for_what_ended_with_another_process_is_a_rest() {
    let (mut s, _sent) = wired(1);
    s.submit("go").unwrap();
    s.step_update(&user_step(0, "go"));
    let out = at(&mut s, "cid", "WAITING_FOR_TASKS");
    assert_eq!(work(&out), ["behind 0", "asks at waiting", "Completed"]);
    assert_eq!(s.runs().works, None);
}

/// It asks no STOP hook where it waits: a goal goes on by a message.
#[test]
fn a_goal_goes_on_where_it_waits() {
    let (mut s, sent) = left_behind();
    s.answer_stop(WAITING, Some("go on"));
    assert!(s.prompt.is_some());
    s.answer_stop(WAITING, None);
    let sent = written(&mut s, &sent);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[1]["automatedTrigger"], "go on");
}

/// A daemon is not waited for: the turn ends at rest, and its end wakes the
/// agent all the same.
#[test]
fn a_daemon_is_not_listed_and_its_end_opens_a_run() {
    let (mut s, _sent) = wired(1);
    s.submit("go").unwrap();
    s.step_update(&user_step(0, "go"));
    command(&mut s, 1, "ACTIVE");
    let out = at(&mut s, "cid", "FULLY_IDLE");
    assert_eq!(work(&out), ["behind 0", "Completed"]);
    assert_eq!(work(&command(&mut s, 1, "DONE")).len(), 1);
    assert_eq!(work(&at(&mut s, "cid", "RUNNING")), ["own"]);
    assert!(s.gate().is_none());
}

/// What the model asks to run, as 0.1.24 asks before it.
fn asks_daemon(s: &mut Session, line: &str) {
    let arguments = json!({ "CommandLine": line, "IsDaemon": true }).to_string();
    s.hook(
        &json!({ "requestId": "h", "type": "LIFECYCLE_HOOK_PRE_TOOL", "preToolArgs": {
        "toolName": "run_command", "trajectoryId": "cid", "stepIndex": 7,
        "argumentsJson": arguments } }),
    );
}

/// A daemon beside a command that is waited for is on no list, so the end of
/// that one does not end it.
#[test]
fn a_daemon_does_not_end_with_the_command_beside_it() {
    let (mut s, _sent) = wired(1);
    s.submit("go").unwrap();
    s.step_update(&user_step(0, "go"));
    asks_daemon(&mut s, "make\nmore");
    command(&mut s, 1, "ACTIVE");
    command(&mut s, 2, "ACTIVE");
    let out = at(&mut s, "cid", "WAITING_FOR_TASKS");
    assert_eq!(work(&out)[0], "behind 1");
    assert!(s.listed[0].id.ends_with('2'), "{:?}", s.listed);
    command(&mut s, 2, "DONE");
    at(&mut s, "cid", "RUNNING");
    finished(&mut s, 3, 8);
    let out = at(&mut s, "cid", "FULLY_IDLE");
    assert_eq!(work(&out), ["behind 0", "Completed"]);
    assert_eq!(work(&command(&mut s, 1, "DONE")).len(), 1, "its own end");
}

/// A session whose process was killed while it waited (0.1.24): what a halt
/// gets is that it waits, and that is the end of the turn.
#[test]
fn a_stop_ends_a_turn_where_the_session_waits_for_ever() {
    let (mut s, _sent) = wired(1);
    s.waits_for_ever = true; // its history has a step that never ended
    s.submit("go").unwrap();
    s.step_update(&user_step(0, "go"));
    s.interrupt();
    let out = at(&mut s, "cid", "WAITING_FOR_TASKS");
    assert_eq!(work(&out), ["Interrupted"]);
    assert!(!s.interrupting && s.runs().works.is_none());
    // One that can be idle says so after it.
    let (mut s, _sent) = wired(1);
    s.submit("go").unwrap();
    s.step_update(&user_step(0, "go"));
    s.interrupt();
    assert!(work(&at(&mut s, "cid", "WAITING_FOR_TASKS")).is_empty());
    assert_eq!(work(&at(&mut s, "cid", "FULLY_IDLE")), ["Interrupted"]);
}

/// There the model cancels a command, which localharness tells nowhere.
#[test]
fn a_cancelled_command_leaves_the_list_where_the_session_waits_for_ever() {
    let (mut s, _sent) = left_behind();
    let out = s.drop_commands();
    assert_eq!(work(&out), ["make… cancelled, 0 left"]);
    let runs = s.runs();
    assert!(runs.works.is_none() && runs.background.is_empty());
    // Also after the next turns.
    s.submit("next").unwrap();
    at(&mut s, "cid", "RUNNING");
    s.step_update(&user_step(2, "next"));
    let out = at(&mut s, "cid", "WAITING_FOR_TASKS");
    assert_eq!(work(&out), ["behind 0", "asks at waiting", "Completed"]);
    assert!(s.waits_for_ever);
    at(&mut s, "cid", "FULLY_IDLE");
    assert!(!s.waits_for_ever);
}

/// Elsewhere it says that it is idle, which ends what was cancelled: the next
/// command that is waited for is the only one of the list.
#[test]
fn a_cancelled_command_is_not_listed_after_the_session_was_idle() {
    let (mut s, _sent) = left_behind();
    s.submit("cancel it").unwrap();
    at(&mut s, "cid", "RUNNING");
    s.step_update(&user_step(2, "cancel it"));
    let out = at(&mut s, "cid", "FULLY_IDLE");
    assert_eq!(work(&out), ["told", "behind 0", "Completed"]);
    s.submit("another").unwrap();
    at(&mut s, "cid", "RUNNING");
    s.step_update(&user_step(3, "another"));
    command(&mut s, 4, "ACTIVE");
    let out = at(&mut s, "cid", "WAITING_FOR_TASKS");
    assert_eq!(work(&out), ["behind 1", "asks at waiting", "Completed"]);
    assert!(s.listed[0].id.ends_with('4'), "{:?}", s.listed);
    assert_eq!(s.runs().background.len(), 1);
}
