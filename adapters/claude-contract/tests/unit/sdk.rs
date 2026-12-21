use serde_json::json;

use super::{
    Sdk, Task, background_tasks, echoes, keep_cut, notification, settle_frame, settle_kept,
    woken_by,
};
use crate::pool::Cut;
use daimon_adapter_kit::Native;

fn cut(why: &str) -> Cut {
    Cut {
        why: why.into(),
        from: "s1".into(),
        to: "s2".into(),
    }
}

fn file(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("seat-cut-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("seat-cut.json");
    let _ = std::fs::remove_file(&file);
    file
}

#[test]
fn a_move_that_cut_nothing_keeps_nothing() {
    let f = file("nothing");
    keep_cut(&f, &cut("quota"), "c1", &[], false).unwrap();
    assert!(!f.exists());
}

/// Each task is told by its own ids, so that what Claude says of it goes
/// where that work belonged; a second cut adds to the first.
#[test]
fn what_a_move_cut_is_kept_and_told_by_its_own_ids() {
    let tasks = background_tasks(&json!([
        { "task_id": "t1", "task_type": "local_agent", "description": " Review the PR ", "tool_use_id": "toolu_1" },
        { "task_id": "t2", "task_type": "local_bash" },
    ]));
    assert_eq!(
        tasks[0],
        Task {
            id: "t1".into(),
            tool: Some("toolu_1".into()),
            described: "Review the PR (local_agent)".into()
        }
    );
    let f = file("told");
    keep_cut(&f, &cut("quota"), "c1", &tasks[..1], false).unwrap();
    keep_cut(&f, &cut("quota"), "c2", &tasks[1..], true).unwrap();
    let kept: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    assert_eq!(kept["tasks"].as_array().unwrap().len(), 2, "{kept}");
    let text = notification(&kept);
    assert!(
        text.contains("ran out of quota") && text.contains("Review the PR (local_agent)"),
        "{text}"
    );
    assert!(text.contains("the reply you were writing"), "{text}");
    let woke: Vec<Native> = woken_by(&text).collect();
    assert!(
        matches!(&woke[..], [Native::Woken(Some(t)), Native::Woken(None), Native::Woken(None)] if t == "toolu_1"),
        "{woke:?}"
    );
}

fn background(n: &[Native]) -> Vec<Vec<String>> {
    n.iter()
        .filter_map(|n| match n {
            Native::Background(t) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

/// Claude Code lists its background tasks: the core is told of each list,
/// and a task's notification ends that task even before the next list.
#[test]
fn background_tasks_are_reported_and_a_notification_ends_its_task() {
    let mut sdk = Sdk::default();
    let listed = sdk.background_frame(&json!({
        "type": "system", "subtype": "background_tasks_changed",
        "tasks": [
            { "task_id": "t1", "task_type": "local_agent", "description": "Review the PR" },
            { "task_id": "t2", "task_type": "local_bash" },
        ],
    }));
    assert_eq!(
        background(&listed),
        vec![vec![
            "Review the PR (local_agent)".to_string(),
            "local_bash t2".to_string()
        ]]
    );
    let woke = sdk.background_frame(&json!({
        "type": "system", "subtype": "task_notification",
        "task_id": "t1", "tool_use_id": "toolu_1", "status": "completed",
    }));
    assert!(matches!(woke.first(), Some(Native::Woken(Some(t))) if t == "toolu_1"));
    assert_eq!(background(&woke), vec![vec!["local_bash t2".to_string()]]);
    // A notification of a task not listed changes nothing.
    let other = sdk.background_frame(&json!({
        "type": "system", "subtype": "task_notification", "task_id": "t9",
    }));
    assert!(background(&other).is_empty());
    let none = sdk.background_frame(&json!({
        "type": "system", "subtype": "background_tasks_changed", "tasks": [],
    }));
    assert_eq!(background(&none), vec![Vec::<String>::new()]);
}

/// Claude's process dies while the adapter lives: its background tasks
/// died with it, and the core is told before the process is gone.
#[test]
fn a_dead_process_leaves_no_background_work() {
    let mut sdk = Sdk::default();
    sdk.background_frame(&json!({
        "type": "system", "subtype": "background_tasks_changed",
        "tasks": [{ "task_id": "t1", "description": "agent" }],
    }));
    let out = sdk.process_ended();
    assert_eq!(background(&out), vec![Vec::<String>::new()]);
    assert!(matches!(out.last(), Some(Native::Gone)));
    assert!(sdk.idle());
    // Nothing was pending: only the end.
    assert_eq!(sdk.process_ended().len(), 1);
}

/// The list a move keeps is the one the core is told of (#1798): a task that
/// ended (its notification) is not told as cut, and a cut keeps the tool ids.
#[test]
fn a_move_keeps_the_background_list_the_core_was_told() {
    let mut sdk = Sdk::default();
    sdk.background_frame(&json!({
        "type": "system", "subtype": "background_tasks_changed",
        "tasks": [
            { "task_id": "t1", "task_type": "local_agent", "description": "Review", "tool_use_id": "toolu_1" },
            { "task_id": "t2", "task_type": "local_bash", "tool_use_id": "toolu_2" },
        ],
    }));
    sdk.background_frame(&json!({
        "type": "system", "subtype": "task_notification", "task_id": "t2", "tool_use_id": "toolu_2",
    }));
    let f = file("list");
    keep_cut(&f, &cut("quota"), "c1", &sdk.background, false).unwrap();
    let kept: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    let text = notification(&kept);
    assert!(
        text.contains("<tool-use-id>toolu_1</tool-use-id>"),
        "{text}"
    );
    assert!(!text.contains("toolu_2"), "{text}");
}

/// The end of the Claude a move cut tells the core its background work is
/// over, once, unless a newer Claude listed work of its own.
#[test]
fn the_end_of_a_cut_claude_ends_its_background_work() {
    let mut sdk = Sdk {
        cut_generation: Some(7),
        ..Sdk::default()
    };
    assert_eq!(background(&sdk.exited(7)), vec![Vec::<String>::new()]);
    assert!(sdk.exited(7).is_empty());
    sdk.cut_generation = Some(8);
    sdk.background_frame(&json!({
        "type": "system", "subtype": "background_tasks_changed",
        "tasks": [{ "task_id": "n1", "description": "new" }],
    }));
    assert!(sdk.exited(8).is_empty());
}

/// Claude says `system/init` with every prompt on the same process: it does
/// not end the tasks that still run (#1801 review r2, point 2). A new
/// process starts with none.
#[test]
fn a_repeated_init_keeps_the_running_tasks() {
    let mut sdk = Sdk::default();
    sdk.background_frame(&json!({
        "type": "system", "subtype": "background_tasks_changed",
        "tasks": [{ "task_id": "t1", "task_type": "local_agent", "description": "Review" }],
    }));
    let init = json!({ "type": "system", "subtype": "init", "capabilities": [] });
    assert_eq!(
        background(&sdk.frame(&init)),
        vec![vec!["Review (local_agent)".to_string()]]
    );
    sdk.background.clear(); // as `start` leaves it for a new process
    assert_eq!(background(&sdk.frame(&init)), vec![Vec::<String>::new()]);
}

fn kept(f: &std::path::Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap()
}

/// A task of the cut process completes while the broker is asked (#1801
/// review r2, point 1): its completion wins over the cut. The one still
/// listed at the process's end was killed; the one the process listed late
/// is kept too.
#[test]
fn a_completion_before_the_end_of_a_cut_process_wins() {
    let tasks = background_tasks(&json!([
        { "task_id": "t1", "task_type": "local_bash", "tool_use_id": "toolu_1" },
        { "task_id": "t2", "task_type": "local_agent", "description": "Review", "tool_use_id": "toolu_2" },
    ]));
    let f = file("settled");
    keep_cut(&f, &cut("quota"), "c1", &tasks, false).unwrap();
    let told = notification(&kept(&f));
    assert_eq!(
        told.matches("<status>unknown</status>").count(),
        2,
        "{told}"
    );
    assert!(!told.contains("Start it again"), "{told}");
    let mut settling = settling(tasks);
    for frame in [
        json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": [
            { "task_id": "t2", "task_type": "local_agent", "description": "Review", "tool_use_id": "toolu_2" },
            { "task_id": "t3", "task_type": "local_bash", "tool_use_id": "toolu_3" },
        ] }),
        json!({ "type": "system", "subtype": "task_notification", "task_id": "t1",
                "tool_use_id": "toolu_1", "status": "completed", "summary": "built",
                "output_file": "/tmp/t1.output" }),
    ] {
        settle_frame(&frame, &mut settling);
    }
    settle_kept(&f, "c1", &settling, true).unwrap();
    let told = notification(&kept(&f));
    let block = |id: &str| {
        told.split("<task-notification>")
            .find(|b| b.contains(&format!("<task-id>{id}</task-id>")))
            .unwrap_or_default()
            .to_string()
    };
    let t1 = block("t1");
    assert!(
        t1.contains("<status>completed</status>") && t1.contains("built"),
        "{told}"
    );
    assert!(
        t1.contains("<output-file>/tmp/t1.output</output-file>"),
        "{told}"
    );
    assert!(
        t1.contains("do not start it again") && !t1.contains("killed"),
        "{told}"
    );
    for id in ["t2", "t3"] {
        assert!(block(id).contains("<status>killed</status>"), "{told}");
    }
}

/// The cut process's end does not come in time: nothing is told as surely
/// failed. An earlier cut's tasks are not settled by this process's frames.
#[test]
fn without_the_end_of_a_cut_process_its_tasks_stay_unsettled() {
    let earlier = background_tasks(&json!([{ "task_id": "old", "tool_use_id": "toolu_o" }]));
    let tasks = background_tasks(&json!([{ "task_id": "t1", "tool_use_id": "toolu_1" }]));
    let f = file("unsettled");
    keep_cut(&f, &cut("quota"), "c1", &earlier, false).unwrap();
    keep_cut(&f, &cut("quota"), "c2", &tasks, false).unwrap();
    settle_kept(&f, "c2", &settling(tasks.clone()), false).unwrap();
    let told = notification(&kept(&f));
    assert_eq!(
        told.matches("<status>unknown</status>").count(),
        2,
        "{told}"
    );
    settle_kept(&f, "c2", &settling(tasks), true).unwrap();
    let told = notification(&kept(&f));
    assert_eq!(told.matches("<status>killed</status>").count(), 1, "{told}");
    assert!(
        told.contains("<task-id>old</task-id><tool-use-id>toolu_o</tool-use-id><status>unknown"),
        "{told}"
    );
}

fn settling(tasks: Vec<Task>) -> Vec<(Task, Option<serde_json::Value>)> {
    tasks.into_iter().map(|t| (t, None)).collect()
}

/// A task id used again by a later process, with another tool call or with
/// none at all (the positional `#0`), is another task (#1801 review r3,
/// point 1): settling the later cut through its end leaves the earlier one
/// unknown, and keeps both tool ids.
#[test]
fn a_task_id_used_again_by_a_later_process_is_another_task() {
    for (first, second) in [
        (
            json!([{ "task_id": "t1", "tool_use_id": "toolu_a" }]),
            json!([{ "task_id": "t1", "tool_use_id": "toolu_b" }]),
        ),
        (
            json!([{ "task_type": "local_bash" }]),
            json!([{ "task_type": "local_bash" }]),
        ),
    ] {
        let (earlier, later) = (background_tasks(&first), background_tasks(&second));
        assert_eq!(earlier[0].id, later[0].id);
        let f = file("reused");
        keep_cut(&f, &cut("quota"), "c1", &earlier, false).unwrap();
        settle_kept(&f, "c1", &settling(earlier.clone()), false).unwrap();
        keep_cut(&f, &cut("quota"), "c2", &later, false).unwrap();
        settle_kept(&f, "c2", &settling(later), true).unwrap();
        let told = notification(&kept(&f));
        let blocks: Vec<&str> = told.split("<task-notification>").skip(1).collect();
        assert_eq!(blocks.len(), 2, "{told}");
        assert!(blocks[0].contains("<status>unknown</status>"), "{told}");
        assert!(blocks[1].contains("<status>killed</status>"), "{told}");
        if earlier[0].tool.is_some() {
            assert!(
                blocks[0].contains("toolu_a") && blocks[1].contains("toolu_b"),
                "{told}"
            );
        }
    }
}

/// A list without the tool id, and a notification that gives it (#1801
/// review r3, point 2): the completed task is told by that tool id, so its
/// answer goes to the turn that started it. Another tool call under the
/// same task id is not taken for it.
#[test]
fn a_tool_id_first_given_by_the_notification_is_kept() {
    let tasks = background_tasks(&json!([{ "task_id": "t1", "task_type": "local_bash" }]));
    assert!(tasks[0].tool.is_none());
    let f = file("tool");
    keep_cut(&f, &cut("quota"), "c1", &tasks, false).unwrap();
    let mut settling = settling(tasks);
    settle_frame(
        &json!({ "type": "system", "subtype": "task_notification", "task_id": "t1",
                 "tool_use_id": "toolu_1", "status": "completed" }),
        &mut settling,
    );
    settle_kept(&f, "c1", &settling, true).unwrap();
    let told = notification(&kept(&f));
    assert!(
        told.contains("<task-id>t1</task-id><tool-use-id>toolu_1</tool-use-id>")
            && told.contains("<status>completed</status>"),
        "{told}"
    );
    assert!(
        matches!(&woken_by(&told).collect::<Vec<_>>()[..], [Native::Woken(Some(t))] if t == "toolu_1")
    );
    // A notification of another tool call under that id does not settle it.
    let mut other = settling_one("t2", Some("toolu_x"));
    settle_frame(
        &json!({ "type": "system", "subtype": "task_notification", "task_id": "t2",
                 "tool_use_id": "toolu_y", "status": "completed" }),
        &mut other,
    );
    assert!(other[0].1.is_none() && other[0].0.tool.as_deref() == Some("toolu_x"));
}

fn settling_one(id: &str, tool: Option<&str>) -> Vec<(Task, Option<serde_json::Value>)> {
    settling(vec![Task {
        id: id.into(),
        tool: tool.map(String::from),
        described: "work".into(),
    }])
}

fn echo(blocks: &[&str], text: &str) -> bool {
    let blocks: Vec<String> = blocks.iter().map(|b| (*b).to_string()).collect();
    echoes(&blocks, text)
}

#[test]
fn the_same_text_is_an_echo_however_its_blocks_are_joined() {
    assert!(echo(&["Done."], "Done."));
    assert!(echo(&["\n  Done.\n"], "Done."));
    assert!(echo(&["One", "Two"], "OneTwo"));
    assert!(echo(&["One", "Two"], "One\nTwo"));
    assert!(echo(&["One", "Two"], "One\n\nTwo"));
    assert!(echo(&["Same", "Same"], "Same\n\nSame"));
}

#[test]
fn spaces_that_mean_something_make_another_text() {
    assert!(!echo(&["print(\"a b\")"], "print(\"ab\")"));
    assert!(!echo(&["if x:\n    y()\nz()"], "if x:\n    y()\n    z()"));
    assert!(!echo(&["x()"], "    x()"));
    assert!(!echo(&["Same", "Same"], "Same"));
}

fn working(n: &[Native]) -> bool {
    n.iter().any(|n| matches!(n, Native::Working))
}

/// The review's parser probe (#1846 r3): one task listed and completed by
/// its notification, then the session's own top-level `message_start` and
/// `thinking_delta`, before any text. Each is native work (`Working`), not
/// only `Busy`; a keep-alive ping and a subagent's frame are not.
#[test]
fn top_level_native_work_is_told_before_its_first_text() {
    let mut sdk = Sdk::default();
    sdk.background_frame(&json!({
        "type": "system", "subtype": "background_tasks_changed",
        "tasks": [{ "task_id": "t1", "task_type": "local_agent", "description": "Review" }],
    }));
    sdk.background_frame(&json!({
        "type": "system", "subtype": "task_notification",
        "task_id": "t1", "tool_use_id": "toolu_1", "status": "completed",
    }));
    let start = sdk.frame(&json!({
        "type": "stream_event", "parent_tool_use_id": null,
        "event": { "type": "message_start", "message": { "id": "m1" } },
    }));
    assert!(working(&start), "{start:?}");
    let thinking = sdk.frame(&json!({
        "type": "stream_event", "parent_tool_use_id": null,
        "event": { "type": "content_block_delta", "delta": { "type": "thinking_delta", "thinking": "hm" } },
    }));
    assert!(working(&thinking), "{thinking:?}");
    assert!(!thinking.iter().any(|n| matches!(n, Native::Text(_))));
    let ping = sdk.frame(&json!({
        "type": "stream_event", "parent_tool_use_id": null, "event": { "type": "ping" },
    }));
    assert!(!working(&ping), "{ping:?}");
    let subagent = sdk.frame(&json!({
        "type": "stream_event", "parent_tool_use_id": "toolu_9",
        "event": { "type": "message_start", "message": { "id": "m2" } },
    }));
    assert!(!working(&subagent), "{subagent:?}");
}

/// What the kit's attribution reads, in order: message boundaries, drafts,
/// wakes, parts, the drafts' end, the stop hook and the end.
fn attribution(n: &[Native]) -> Vec<String> {
    n.iter()
        .filter_map(|n| match n {
            Native::MessageStarted => Some("start".into()),
            Native::Text(t) => Some(format!("text {t}")),
            Native::Woken(t) => Some(format!("woken {}", t.as_deref().unwrap_or("?"))),
            Native::Part(t) => Some(format!("part {t}")),
            Native::DraftsOver => Some("drafts over".into()),
            Native::StopHook(_) => Some("stop hook".into()),
            Native::Ended(e) => Some(format!("ended {e:?}")),
            _ => None,
        })
        .collect()
}

fn top(event: &serde_json::Value) -> serde_json::Value {
    json!({ "type": "stream_event", "parent_tool_use_id": null, "event": event })
}

/// A top-level message drafts "already here"; then tool 1's task notifies.
fn drafted_then_woken(sdk: &mut Sdk) -> Vec<Native> {
    let mut out = sdk.frame(&json!({
        "type": "system", "subtype": "background_tasks_changed",
        "tasks": [{ "task_id": "k1", "task_type": "local_bash", "description": "work", "tool_use_id": "tool1" }],
    }));
    out.extend(sdk.frame(&top(
        &json!({ "type": "message_start", "message": { "id": "m0" } }),
    )));
    out.extend(sdk.frame(&top(&json!({ "type": "content_block_delta",
        "delta": { "type": "text_delta", "text": "already here" } }))));
    out.extend(sdk.frame(&json!({
        "type": "system", "subtype": "task_notification",
        "task_id": "k1", "tool_use_id": "tool1", "status": "completed",
    })));
    out
}

fn result(text: &str) -> serde_json::Value {
    json!({ "type": "result", "subtype": "success", "is_error": false, "result": text })
}

/// The review's closing probe (#1846 r7): the same text closes through an
/// assistant frame, through the Stop hook's last message and the result
/// with no assistant frame, or through the result alone. In each the final
/// part comes before the drafts' end, so the kit attributes it with its
/// draft's evidence before that evidence is dropped; with no part the
/// drafts are only dropped.
#[test]
fn a_final_part_comes_before_the_drafts_end_on_every_closing_path() {
    let head = ["start", "text already here", "woken tool1"]
        .map(String::from)
        .to_vec();
    let cases: [(&str, Vec<serde_json::Value>, Vec<&str>); 3] = [
        (
            "assistant, then result",
            vec![
                json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "id": "m0",
                    "content": [{ "type": "text", "text": "already here" }] } }),
                result("already here"),
            ],
            vec!["part already here", "drafts over", "ended Completed"],
        ),
        (
            "stop hook, then result",
            vec![
                json!({ "type": "control_request", "request_id": "h1", "request": {
                    "subtype": "hook_callback", "callback_id": "stop",
                    "input": { "last_assistant_message": "already here" } } }),
                result("already here"),
            ],
            vec![
                "part already here",
                "drafts over",
                "stop hook",
                "drafts over",
                "ended Completed",
            ],
        ),
        (
            "result alone",
            vec![result("already here")],
            vec!["part already here", "drafts over", "ended Completed"],
        ),
    ];
    for (name, frames, tail) in cases {
        let mut sdk = Sdk::default();
        let mut out = drafted_then_woken(&mut sdk);
        for f in &frames {
            out.extend(sdk.frame(f));
        }
        let mut expected = head.clone();
        expected.extend(tail.into_iter().map(String::from));
        assert_eq!(attribution(&out), expected, "{name}");
    }
}

/// A result with nothing to add drops the drafts and gives no part.
#[test]
fn a_result_with_no_text_only_drops_the_drafts() {
    let mut sdk = Sdk::default();
    let mut out = drafted_then_woken(&mut sdk);
    out.extend(sdk.frame(&result("")));
    assert_eq!(
        attribution(&out)[3..],
        ["drafts over".to_string(), "ended Completed".to_string()]
    );
}

/// The review's message probe (#1846 r7): a top-level `message_start` is the
/// kit's message boundary, before the next draft, also when the new
/// message repeats the earlier one's words; a subagent's message is not.
#[test]
fn a_top_level_message_start_is_told_and_a_subagents_is_not() {
    let mut sdk = Sdk::default();
    let mut out = drafted_then_woken(&mut sdk);
    out.extend(sdk.frame(&top(
        &json!({ "type": "message_start", "message": { "id": "m1" } }),
    )));
    out.extend(sdk.frame(&top(&json!({ "type": "content_block_delta",
        "delta": { "type": "text_delta", "text": "already here" } }))));
    assert_eq!(
        attribution(&out)[3..],
        ["start".to_string(), "text already here".to_string()]
    );
    let sub = sdk.frame(
        &json!({ "type": "stream_event", "parent_tool_use_id": "toolu_sub",
        "event": { "type": "message_start", "message": { "id": "s1" } } }),
    );
    assert!(attribution(&sub).is_empty(), "{sub:?}");
}
