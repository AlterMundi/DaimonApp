//! The family's standing rule, and the stop at rest that lets the core
//! emulate a steer (contract 1.11).

use daimon_adapter_kit::{Backend, Native};
use serde_json::json;

use super::*;

/// A prompt the agent took (it sent something for it).
fn prompting() -> Acp {
    Acp {
        antigravity: true,
        prompt: Some("p1".into()),
        started: true,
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

/// Antigravity's ACP takes the standing text only at its system prompt's
/// append slot (no replacement of its own prompt): the whole base context
/// goes there, the identity first, on `session/new` and `session/load` alike
/// (`session_params`). The longest the entry gives still fits.
#[test]
fn antigravity_takes_the_whole_base_context_at_system_rank() {
    let base = daimon_core::contract::BaseContext {
        engine: "the new core: daimon-entry".into(),
        conversation_name: Some("Ratios".into()),
        dmk_writer: None,
        ..Default::default()
    };
    let facts = daimon_adapter_kit::context::Facts {
        harness: "acp",
        profile: "antigravity",
        version: "1.6.1",
        model: Some("gemini-4-neon-high"),
        conversation: "160773344:1",
        workspace: "/w",
        ..Default::default()
    };
    let block = daimon_adapter_kit::context::block(&base, &facts);
    let longest = format!(
        "{}\n\n{}\n\n{}",
        "x".repeat(16 * 1024),
        "o".repeat(16 * 1024),
        "d".repeat(16 * 1024)
    );
    let standing =
        daimon_adapter_kit::driver::compose_standing(&longest, Some(&block), Some(SHORT_FIRST));
    let init = json!({ "agentCapabilities": { "_meta": { "antigravity": { "systemPrompt": { "append": true } } } } });
    let meta = antigravity::identity(&init, &standing).unwrap();
    let given = meta["antigravity"]["systemPrompt"]["append"]
        .as_str()
        .unwrap();
    assert!(given.starts_with("xxx"));
    assert!(
        given.contains(
            "Harness: acp (antigravity profile), version 1.6.1. Model: gemini-4-neon-high."
        )
    );
    assert!(given.ends_with(SHORT_FIRST));
    let over = "x".repeat(daimon_adapter_kit::context::MAX_STANDING_BYTES + 3 + SHORT_FIRST.len());
    assert!(antigravity::identity(&init, &over).is_err());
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

/// Review r2 of #1791: a prompt just written is not at rest: a cancel then
/// may end it before the agent did anything with it.
#[test]
fn a_prompt_the_agent_did_not_take_yet_is_not_at_rest() {
    let mut acp = Acp {
        started: false,
        ..prompting()
    };
    assert!(!acp.at_rest());
    let mut out = Vec::new();
    acp.reached(&mut out);
    assert!(matches!(out.as_slice(), [Native::Echoed]), "{out:?}");
    assert!(acp.at_rest());
}

/// Review r2 of #1791: a daemon that a turn of the agent's own started goes
/// on after that turn, and keeps a later prompt from rest.
#[test]
fn a_daemon_of_the_agents_own_turn_keeps_a_later_prompt_from_rest() {
    let mut acp = Acp {
        antigravity: true,
        ..Acp::default()
    };
    let mut out = Vec::new();
    let call = json!({ "sessionUpdate": "tool_call", "toolCallId": "d1", "name": "run_command",
                       "status": "in_progress", "rawInput": { "CommandLine": "npm run dev", "IsDaemon": true } });
    acp.own_turn(&call, &mut out);
    let done =
        json!({ "sessionUpdate": "tool_call_update", "toolCallId": "d1", "status": "completed" });
    acp.own_turn(&done, &mut out);
    acp.end_own_turn(&mut out);
    assert!(acp.outside.is_none(), "its own turn is over");
    let later = Acp {
        own_daemons: std::mem::take(&mut acp.own_daemons),
        ..prompting()
    };
    assert!(!later.at_rest(), "the daemon would end with a cancel");
    // A tool call of its own that is no daemon leaves nothing.
    let mut acp = Acp {
        antigravity: true,
        ..Acp::default()
    };
    let read = json!({ "sessionUpdate": "tool_call", "toolCallId": "r1", "name": "read_file",
                       "status": "in_progress", "rawInput": { "Path": "a" } });
    acp.own_turn(&read, &mut out);
    assert!(acp.own_daemons.is_empty());
}

/// Review r2 of #1791: a tool call the agent was allowed to run may run
/// before any update tells of it: no rest until one does.
#[test]
fn a_tool_allowed_to_run_keeps_the_prompt_from_rest_until_it_is_seen() {
    let mut acp = prompting();
    let mut out = Vec::new();
    let call = json!({ "toolCallId": "g1", "name": "run_command", "rawInput": { "CommandLine": "cargo test" } });
    acp.allowed(&call, &mut out);
    assert!(!acp.at_rest(), "the allowed tool would be cut");
    let running =
        json!({ "sessionUpdate": "tool_call_update", "toolCallId": "g1", "status": "in_progress" });
    acp.activity(&running, &mut out);
    // Now the kit sees it open (its own rule waits for its end).
    assert!(
        out.iter()
            .any(|n| matches!(n, Native::ToolStart(t) if t == "g1"))
    );
    assert!(acp.at_rest());
    // A prompt's end forgets what it was allowed.
    acp.allowed(
        &json!({ "toolCallId": "g2", "name": "read_file" }),
        &mut out,
    );
    acp.prompt_over(false);
    assert!(acp.granted.is_empty());
}

/// Review r5 of #1791: a daemon the agent was allowed to run between our
/// prompts, in a turn of its own that tells nothing more of it, is known work
/// for the life of the process: a later prompt that works is not at rest.
#[test]
fn a_daemon_allowed_between_prompts_keeps_a_later_prompt_from_rest() {
    let mut acp = Acp {
        grants: Grants::All,
        ..prompting()
    };
    let mut out = Vec::new();
    // t1 ends.
    acp.prompt_over(false);
    // In its own turn the agent asks to run a daemon, is allowed once, and
    // sends no update of it.
    let ask = json!({ "jsonrpc": "2.0", "id": "ask-1", "method": "session/request_permission",
        "params": { "sessionId": "s", "toolCall": { "toolCallId": "ask-1", "name": "run_command",
                    "rawInput": { "CommandLine": "npm run dev", "IsDaemon": true } },
                    "options": [{ "optionId": "allow_once", "kind": "allow_once", "name": "Allow" },
                                { "optionId": "reject_once", "kind": "reject_once", "name": "Reject" }] } });
    acp.request(&ask, &mut out);
    assert!(acp.own_daemons.contains("ask-1"), "{:?}", acp.own_daemons);
    // t2 enters, and the agent works on it.
    acp.prompt = Some("p2".into());
    acp.now = Some(Left {
        asker: None,
        unfinished: false,
        daemons: HashSet::new(),
    });
    acp.started = false;
    acp.reached(&mut out);
    assert!(!acp.at_rest(), "a cancel would end the daemon");
    acp.prompt_over(false);
    assert!(!acp.own_daemons.is_empty(), "it goes on after t2 as well");
    // A refused one, or one that is no daemon, leaves nothing.
    for (grants, name, daemon) in [
        (Grants::Nothing, "run_command", true),
        (Grants::All, "read_file", false),
    ] {
        let mut acp = Acp {
            grants,
            antigravity: true,
            ..Acp::default()
        };
        let mut ask = ask.clone();
        ask["params"]["toolCall"]["name"] = json!(name);
        ask["params"]["toolCall"]["rawInput"]["IsDaemon"] = json!(daemon);
        acp.request(&ask, &mut out);
        assert!(acp.own_daemons.is_empty(), "{name}");
    }
}

/// The name the owner's list, the offer and the watch of the Matrix body use
/// is the one of the harness, never the contract's.
#[test]
fn the_owners_list_can_name_every_agent() {
    use daimon_adapter_kit::HARNESSES;
    for profile in AGENTS {
        assert_eq!(Acp::default().listed_as(profile), profile);
        assert!(HARNESSES.contains(&profile), "{profile}");
    }
    let muse = crate::muse::Muse::default().listed_as("muse");
    assert!(HARNESSES.contains(&muse));
}
