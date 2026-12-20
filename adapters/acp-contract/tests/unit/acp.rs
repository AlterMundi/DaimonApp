//! The family's standing rule, and the stop at rest that lets the core
//! emulate a steer (contract 1.11).

use daimon_adapter_kit::{Backend, Native};
use serde_json::json;

use super::*;

fn prompting() -> Acp {
    Acp {
        antigravity: true,
        prompt: Some("p1".into()),
        now: Some(Left {
            asker: None,
            unfinished: false,
            daemons: HashSet::new(),
        }),
        ..Acp::default()
    }
}

#[test]
fn the_agents_steer_by_a_stop_at_rest() {
    for profile in AGENTS {
        let caps = Acp::default().capabilities(profile).unwrap();
        assert!(!caps.steer, "{profile}");
        assert!(caps.interrupt_at_rest, "{profile}");
        assert_eq!(caps.interrupt, Some(InterruptSupport::Native));
    }
}

#[test]
fn the_agents_write_a_short_message_before_long_work() {
    for profile in AGENTS {
        assert_eq!(Acp::default().standing_rule(profile), Some(SHORT_FIRST));
    }
    assert_eq!(Acp::default().standing_rule("muse"), None);
    assert!(
        SHORT_FIRST
            .starts_with("Before you start a long process or tool, first write a short message")
    );
    // It fits beside the longest standing identity the entry gives.
    let longest = format!(
        "{}\n\n{}\n\n{SHORT_FIRST}",
        "x".repeat(16 * 1024),
        daimon_adapter_kit::files::RULE
    );
    let init = json!({ "agentCapabilities": { "_meta": { "antigravity": { "systemPrompt": { "append": true } } } } });
    let meta = antigravity::identity(&init, &longest).unwrap();
    assert_eq!(
        meta["antigravity"]["systemPrompt"]["append"],
        json!(longest)
    );
}

#[test]
fn a_tool_call_closes_the_message_before_it() {
    let mut acp = prompting();
    let mut out = Vec::new();
    let chunk = json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m1",
                        "content": { "type": "text", "text": "I will run the tests." } });
    acp.activity(&chunk, &mut out);
    let call = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "name": "run_command",
                       "status": "in_progress", "rawInput": { "CommandLine": "cargo test" } });
    out.clear();
    acp.activity(&call, &mut out);
    // The message is whole, and goes out (as a message of the turn) before
    // the tool's work.
    assert!(
        matches!(out.first(), Some(Native::Part(t)) if t == "I will run the tests."),
        "{out:?}"
    );
    assert!(
        out.iter()
            .any(|n| matches!(n, Native::ToolStart(t) if t == "t1"))
    );
}

#[test]
fn at_rest_only_while_the_prompt_runs_alone() {
    assert!(prompting().at_rest());
    // No prompt of ours yet, or none any more.
    assert!(!Acp::default().at_rest());
    // Held behind a turn of the agent's own.
    let held = Acp {
        held: Some("text".into()),
        ..prompting()
    };
    assert!(!held.at_rest());
    let outside = Acp {
        outside: Some(Outside {
            tools: HashSet::new(),
            at: Instant::now(),
            quiet: QUIET,
        }),
        ..prompting()
    };
    assert!(!outside.at_rest());
    // A daemon of this prompt, or of an earlier one, would end with a cancel.
    let mut daemon = prompting();
    let call = json!({ "sessionUpdate": "tool_call", "toolCallId": "d1", "name": "run_command",
                       "status": "in_progress", "rawInput": { "CommandLine": "npm run dev", "IsDaemon": true } });
    daemon.activity(&call, &mut Vec::new());
    assert!(!daemon.at_rest());
    let earlier = Acp {
        left: vec![Left {
            asker: None,
            unfinished: true,
            daemons: HashSet::new(),
        }],
        ..prompting()
    };
    assert!(!earlier.at_rest());
}
