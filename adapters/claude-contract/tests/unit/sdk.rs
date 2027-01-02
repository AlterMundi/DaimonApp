use serde_json::json;

use super::{
    LABEL, OVER, Restore, Sdk, Task, background_tasks, echoes, entry, in_parts, keep_cut, label,
    notification, settle_frame, settle_kept, woken_by,
};
use crate::pool::Cut;
use daimon_adapter_kit::{Handed, Native};

fn cut(why: &str) -> Cut {
    Cut {
        why: why.into(),
        from: "s1".into(),
        to: "s2".into(),
    }
}

/// A file whose folder goes with the test, also when it fails.
struct Kept(std::path::PathBuf);

impl std::ops::Deref for Kept {
    type Target = std::path::PathBuf;
    fn deref(&self) -> &std::path::PathBuf {
        &self.0
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
    }
}

fn file(name: &str) -> Kept {
    let dir = std::env::temp_dir().join(format!("seat-cut-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("seat-cut.json");
    let _ = std::fs::remove_file(&file);
    Kept(file)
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
            owner: None,
            command: false,
            id: "t1".into(),
            tool: Some("toolu_1".into()),
            described: "Review the PR (local_agent)".into()
        }
    );
    let f = file("told");
    keep_cut(&f, &cut("quota"), "c1", &tasks[..1], false).unwrap();
    keep_cut(&f, &cut("quota"), "c2", &tasks[1..], true).unwrap();
    let kept: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&*f).unwrap()).unwrap();
    assert_eq!(kept["tasks"].as_array().unwrap().len(), 2, "{kept}");
    let text = notification(&kept);
    assert!(
        text.contains("ran out of quota") && text.contains("Review the PR (local_agent)"),
        "{text}"
    );
    assert!(text.contains("the reply you were writing"), "{text}");
    let woke: Vec<Native> = woken_by(&text, |call, _| call).collect();
    assert!(
        matches!(&woke[..], [Native::Woken(Some(t)), Native::Told(a), Native::Woken(None), Native::Told(b), Native::Woken(None)]
            if t == "toolu_1" && a == "t1" && b != a),
        "{woke:?}"
    );
}

fn background(n: &[Native]) -> Vec<Vec<String>> {
    n.iter()
        .filter_map(|n| match n {
            Native::Background(t) | Native::TaskEnded { tasks: t, .. } => {
                Some(t.iter().map(|t| t.what.clone()).collect())
            }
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
    // Its end is told with its status, exit code and output file, also when
    // it left the list just before.
    sdk.background_frame(&json!({
        "type": "system", "subtype": "background_tasks_changed", "tasks": [],
    }));
    let ended = sdk.background_frame(&json!({
        "type": "system", "subtype": "task_notification", "task_id": "t2", "status": "failed",
        "summary": "Background command \"x\" failed with exit code 3", "output_file": "/tmp/t2.output",
    }));
    let Some(Native::TaskEnded { ended, tasks, .. }) = ended.last() else {
        panic!("{ended:?}");
    };
    assert!(tasks.is_empty());
    assert_eq!(
        (
            ended.task.as_str(),
            ended.status.as_deref(),
            ended.exit_code,
            ended.path.as_deref()
        ),
        (
            "local_bash t2",
            Some("failed"),
            Some(3),
            Some("/tmp/t2.output")
        )
    );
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

/// The frame of a command that ran in the turn itself and was cut with it, as
/// 2.1.354 sends it. Taken for a wake, the next report of the background would
/// have two turns it could be of, and be kept.
#[test]
fn the_end_of_a_command_of_the_turn_wakes_nobody() {
    let mut sdk = Sdk::default();
    sdk.background_frame(&json!({
        "type": "system", "subtype": "background_tasks_changed",
        "tasks": [{ "task_id": "b1", "task_type": "local_bash", "description": "Tick" }],
    }));
    for status in ["stopped", "completed"] {
        let ended = sdk.background_frame(&json!({
            "type": "system", "subtype": "task_notification", "task_id": "f1", "tool_use_id": "toolu_f",
            "status": status, "summary": "Wait 20 seconds", "output_file": "", "duration_ms": 6811,
        }));
        assert!(ended.is_empty() && !sdk.woken, "{ended:?}");
    }
    let woke = sdk.background_frame(&json!({
        "type": "system", "subtype": "task_notification", "task_id": "b1", "tool_use_id": "toolu_b",
        "status": "completed", "output_file": "/tmp/b1.output",
    }));
    assert!(matches!(woke.first(), Some(Native::Woken(Some(t))) if t == "toolu_b"));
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
        serde_json::from_str(&std::fs::read_to_string(&*f).unwrap()).unwrap();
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

/// Claude says that it compacts before it has compacted, and no more once it
/// goes on, also where nothing came of it. What it says beside it tells
/// nothing.
#[test]
fn that_it_compacts_is_told_as_it_begins_and_once() {
    let mut sdk = Sdk::default();
    let status =
        |s: serde_json::Value| json!({ "type": "system", "subtype": "status", "status": s });
    let mut told = |v: &serde_json::Value| -> Vec<String> {
        let out = sdk.frame(v, None);
        out.iter().map(|n| format!("{n:?}")).collect()
    };
    let none: [&str; 0] = [];
    assert_eq!(told(&status(json!("requesting"))), none);
    assert_eq!(told(&status(json!("compacting"))), ["Compacting(true)"]);
    assert_eq!(told(&status(json!("compacting"))), none);
    let over = json!({ "type": "system", "subtype": "compact_boundary" });
    assert_eq!(told(&over), ["Compacted"]);
    assert_eq!(told(&status(json!(null))), none);
    assert_eq!(told(&status(json!("compacting"))), ["Compacting(true)"]);
    let mut left = status(json!(null));
    left["compact_result"] = json!("failed");
    assert_eq!(told(&left), ["Compacting(false)"]);
    // A subagent's own is not the session's, and hides none of it.
    for of in ["parent_tool_use_id", "agent_id"] {
        for s in [json!("compacting"), json!(null)] {
            let mut its = status(s);
            its[of] = json!("sub");
            assert_eq!(told(&its), none);
        }
        let mut its = over.clone();
        its[of] = json!("sub");
        assert_eq!(told(&its), none);
    }
    assert_eq!(told(&status(json!("compacting"))), ["Compacting(true)"]);
    for mut its in [status(json!(null)), over] {
        its["agent_id"] = json!("sub");
        assert_eq!(told(&its), none);
    }
    assert_eq!(told(&status(json!(null))), ["Compacting(false)"]);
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
        background(&sdk.frame(&init, None)),
        vec![vec!["Review (local_agent)".to_string()]]
    );
    sdk.background.clear(); // as `start` leaves it for a new process
    assert_eq!(
        background(&sdk.frame(&init, None)),
        vec![Vec::<String>::new()]
    );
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
        matches!(&woken_by(&told, |call, _| call).collect::<Vec<_>>()[..], [Native::Woken(Some(t)), Native::Told(id)] if t == "toolu_1" && id == "t1")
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
        command: true,
        owner: None,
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

/// Two tasks described alike keep their ids, listed and ended.
#[test]
fn tasks_described_alike_keep_their_ids() {
    let mut sdk = Sdk::default();
    let task =
        |id: &str| json!({ "task_id": id, "task_type": "local_agent", "description": "Review" });
    let listed = sdk.background_frame(&json!({
        "subtype": "background_tasks_changed", "tasks": [task("t1"), task("t2")],
    }));
    let Some(Native::Background(tasks)) = listed.last() else {
        panic!("{listed:?}");
    };
    let ids: Vec<&str> = tasks.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["t1", "t2"]);
    let ended = sdk.background_frame(&json!({
        "subtype": "task_notification", "task_id": "t2", "status": "completed",
    }));
    let Some(Native::TaskEnded { ended, tasks, .. }) = ended.last() else {
        panic!("{ended:?}");
    };
    assert_eq!(ended.id.as_deref(), Some("t2"));
    assert_eq!(tasks[0].id, "t1");
}

fn list(tasks: &[&str], waiting: &[&str]) -> serde_json::Value {
    let tasks: Vec<_> = tasks
        .iter()
        .map(|t| match *t {
            "agent" => {
                json!({ "task_id": "agent", "task_type": "local_agent", "description": "Review" })
            }
            "own" => json!({ "task_id": "own", "task_type": "local_bash", "description": "mine" }),
            _ => json!({ "task_id": "cmd", "task_type": "local_bash", "parent_task_id": "agent",
                         "description": "set -e\nmake all" }),
        })
        .collect();
    let mut v = json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": tasks });
    if !waiting.is_empty() {
        v["waiting_task_ids"] = json!(waiting);
    }
    v
}

fn over(id: &str) -> serde_json::Value {
    let mut v = json!({ "type": "system", "subtype": "task_notification", "task_id": id,
                        "tool_use_id": format!("toolu_{id}"), "status": "completed" });
    if id == "cmd" {
        v["owned_by_subagent"] = json!(true);
    }
    v
}

/// Whether the session was woken, and whether a subagent heard of the end.
fn end_of(sdk: &mut Sdk, id: &str) -> (bool, bool) {
    let out = sdk.frame(&over(id), None);
    let heard = out
        .iter()
        .find_map(|n| match n {
            Native::TaskEnded { heard, .. } => Some(*heard),
            _ => None,
        })
        .expect("its end is told");
    (out.iter().any(|n| matches!(n, Native::Woken(_))), heard)
}

/// A subagent hears of the end of its command while it works, inside a tool
/// call too, and while it waits for it; then the session does not wake. One
/// that failed or was stopped does not, and nobody else did (#1951).
#[test]
fn the_end_of_a_subagents_command_is_told_to_it_while_it_can_hear() {
    let mut works = Sdk::default();
    works.frame(&list(&["agent", "cmd", "own"], &[]), None);
    assert_eq!(end_of(&mut works, "cmd"), (false, true));
    assert_eq!(end_of(&mut works, "own"), (true, false));
    assert_eq!(end_of(&mut works, "agent"), (true, false));

    let mut inside = Sdk::default();
    inside.frame(
        &json!({ "type": "system", "subtype": "task_started", "task_id": "agent",
                          "task_type": "local_agent", "is_backgrounded": false }),
        None,
    );
    inside.frame(&list(&["cmd"], &[]), None);
    assert_eq!(end_of(&mut inside, "cmd"), (false, true));

    let mut failed = Sdk::default();
    failed.frame(&list(&["agent", "cmd"], &[]), None);
    end_of(&mut failed, "agent");
    failed.frame(&list(&["cmd"], &[]), None);
    assert_eq!(end_of(&mut failed, "cmd"), (false, false));
}

/// A subagent that waits for its command is work left until it ends for good:
/// also in the list between the two, which names no task.
#[test]
fn a_subagent_that_waits_for_its_command_is_never_rest() {
    let mut sdk = Sdk::default();
    sdk.frame(&list(&["agent", "cmd"], &[]), None);
    end_of(&mut sdk, "agent");
    let names = |n: &[Native]| background(n).pop().unwrap();
    let left = sdk.frame(&list(&["cmd"], &["agent"]), None);
    assert_eq!(
        names(&left),
        ["set -e… (local_bash)", "Review (local_agent)"]
    );
    assert_eq!(end_of(&mut sdk, "cmd"), (false, true));
    let between = sdk.frame(&list(&[], &["agent"]), None);
    assert_eq!(names(&between), ["Review (local_agent)"]);
    sdk.frame(&list(&["agent"], &[]), None);
    assert_eq!(end_of(&mut sdk, "agent"), (true, false));
    assert!(names(&sdk.frame(&list(&[], &[]), None)).is_empty());
}

/// A task is called by one short line, also in what a move tells of it.
#[test]
fn a_task_is_never_called_by_a_whole_script() {
    assert_eq!(label(" Run the tests \n"), "Run the tests");
    assert_eq!(label("set -e\nmake all"), "set -e…");
    assert_eq!(label(&"ñ".repeat(300)).chars().count(), LABEL + 1);
    let [t] = &background_tasks(&list(&["cmd"], &[])["tasks"])[..] else {
        panic!()
    };
    let said = |s: &str| entry(t, "c", &json!({ "summary": s }), "ended")["summary"].clone();
    assert_eq!(
        said("Background command \"set -e\nmake all\" completed (exit code 0)"),
        "completed (exit code 0)"
    );
    assert_eq!(said("set -e\nmake all"), "set -e…");
}

fn prompt(task: &str, call: Option<&str>) -> String {
    let call = call.map_or_else(String::new, |c| format!("<tool-use-id>{c}</tool-use-id>"));
    format!(
        "<task-notification>\n<task-id>{task}</task-id>\n{call}<status>completed</status></task-notification>"
    )
}

/// The tool call a prompt's end is taken to be of.
fn read_as(sdk: &mut Sdk, call: Option<&str>) -> Option<String> {
    let out = sdk.read(&prompt("agent", call));
    let [Native::Woken(call), Native::Told(task)] = &out[..] else {
        panic!("{out:?}")
    };
    assert_eq!(task, "agent");
    call.clone()
}

fn ends_by(sdk: &mut Sdk, call: &str) {
    sdk.frame(&list(&["agent"], &[]), None);
    sdk.frame(
        &json!({ "type": "system", "subtype": "task_notification", "task_id": "agent",
                        "tool_use_id": call, "status": "completed" }),
        None,
    );
}

/// A prompt that names only the subagent is of the call its frame named, read
/// once by the hook and once by the replay; never where two could be meant
/// (#1961).
#[test]
fn an_end_without_its_call_is_of_the_one_its_frame_named() {
    let mut sdk = Sdk::default();
    assert_eq!(read_as(&mut sdk, None), None, "no frame said it");
    ends_by(&mut sdk, "first");
    assert_eq!(read_as(&mut sdk, Some("first")).as_deref(), Some("first"));
    ends_by(&mut sdk, "first");
    for _ in 0..2 {
        assert_eq!(read_as(&mut sdk, None).as_deref(), Some("first"));
    }
    // Another request resumed it before the model read of that end.
    ends_by(&mut sdk, "second");
    assert_eq!(read_as(&mut sdk, None), None);
    assert_eq!(read_as(&mut sdk, Some("second")).as_deref(), Some("second"));
    ends_by(&mut sdk, "second");
    assert_eq!(read_as(&mut sdk, None).as_deref(), Some("second"));
}

/// One that Claude says waits is work, also when no list ever named it.
#[test]
fn a_waiting_subagent_nobody_listed_is_work() {
    let mut sdk = Sdk::default();
    let left = sdk.frame(&list(&["cmd"], &["agent"]), None);
    let names = background(&left).pop().unwrap();
    assert_eq!(names, ["set -e… (local_bash)", "local_agent agent"]);
    assert_eq!(end_of(&mut sdk, "cmd"), (false, true));
    assert!(
        background(&sdk.frame(&list(&[], &[]), None))
            .pop()
            .unwrap()
            .is_empty()
    );
}

/// A subagent inside a tool call hears until it ends, and those that never
/// say their end are not kept for ever.
#[test]
fn a_subagent_inside_a_call_hears_until_it_ends() {
    let starts = |id: &str| {
        json!({ "type": "system", "subtype": "task_started", "task_id": id,
                "task_type": "local_agent", "is_backgrounded": false })
    };
    let mut sdk = Sdk::default();
    sdk.frame(&starts("agent"), None);
    sdk.frame(&over("agent"), None);
    assert!(sdk.inside.is_empty());
    sdk.frame(&list(&["cmd"], &[]), None);
    assert_eq!(end_of(&mut sdk, "cmd"), (false, false));
    for n in 0..2 * OVER {
        sdk.frame(&starts(&n.to_string()), None);
    }
    assert_eq!(sdk.inside.len(), OVER);
}

/// The frames of the real Claude Code, as `claude_tasks_real.py` recorded
/// them: what the other tests write by hand is what it says.
#[test]
fn the_recorded_frames_are_read_as_the_written_ones() {
    let sample: serde_json::Value =
        serde_json::from_str(include_str!("../samples/claude-tasks.json")).unwrap();
    let run = |case: &str| {
        let mut sdk = Sdk::default();
        let (mut ends, mut reads, mut between) = (Vec::new(), Vec::new(), false);
        for v in sample["cases"][case].as_array().expect(case) {
            if let (true, Some(prompt)) = (v["type"].is_null(), v["prompt"].as_str()) {
                reads.extend(sdk.read(prompt).into_iter().filter_map(|n| match n {
                    Native::Woken(call) => Some(call),
                    _ => None,
                }));
                continue;
            }
            for n in sdk.frame(v, None) {
                if let Native::TaskEnded { ended, heard, .. } = n {
                    ends.push((ended.task, heard, ended.untold));
                }
            }
            between |= v["tasks"] == json!([]) && !sdk.background.is_empty();
        }
        assert!(sdk.background.is_empty(), "{case}: something is left");
        (ends, reads, between)
    };
    let end = |what: &str, heard, untold| (what.to_string(), heard, untold);
    let agent = || end("sub work (local_agent)", false, false);
    let call = || Some("toolu_agent".to_string());
    let command = "sleep 2… (local_bash)";
    assert_eq!(
        run("waits"),
        (
            vec![agent(), end(command, true, false), agent()],
            vec![call(), call()],
            true
        )
    );
    assert_eq!(
        run("fails"),
        (
            vec![agent(), end(command, false, true)],
            vec![call()],
            false
        )
    );
    assert_eq!(
        run("inside"),
        (vec![end(command, true, false)], vec![], false)
    );
}

/// The limits as the real Claude Code tells them: far from a limit, how much is
/// used stands in `unifiedWindows` alone, for each window.
#[test]
fn the_recorded_limits_tell_how_much_of_each_window_is_used() {
    let sample: serde_json::Value =
        serde_json::from_str(include_str!("../samples/rate-limits.json")).unwrap();
    let read = |event: &serde_json::Value| {
        let told = Sdk::default().frame(event, None).into_iter();
        let mut told: Vec<_> = told
            .filter_map(|n| match n {
                Native::Usage(windows) => Some(windows),
                _ => None,
            })
            .flatten()
            .map(|w| (w.minutes, w.used_percent, w.resets_at))
            .collect();
        told.sort_by_key(|(minutes, ..)| *minutes);
        told
    };
    let (five, week) = (1_796_487_600, 1_796_508_000);
    for (case, windows) in [
        (
            "allowed",
            vec![
                (300, Some(75.0), 1_796_463_000),
                (10_080, Some(36.0), 1_796_472_000),
            ],
        ),
        (
            "allowed_warning",
            vec![(300, Some(91.0), five), (10_080, Some(65.0), week)],
        ),
        (
            "rejected",
            vec![(300, Some(101.0), five), (10_080, Some(66.0), week)],
        ),
        // Refused with nothing more: that window is used up.
        ("rejected_alone", vec![(300, Some(100.0), 1_796_518_200)]),
    ] {
        assert_eq!(read(&sample[case]), windows, "{case}");
    }
    // A limit known by its reset alone.
    let mut bare = sample["rejected_alone"].clone();
    bare["rate_limit_info"]["status"] = json!("allowed");
    assert_eq!(read(&bare), [(300, None, 1_796_518_200)]);
}

/// The longest block of the core fits in the hooks, whatever its lines: whole
/// ones where they fit so, and cut ones where that would waste too much. One
/// that fits in no way is told.
#[test]
fn the_longest_block_fits_in_the_hooks() {
    let framed = daimon_core::engine::continuity::BLOCK_MAX + 200;
    for line in [2, 80, 4_800, 6_000, 9_400, 9_600, 80_000] {
        let text = format!("{}\n", "y".repeat(line - 1)).repeat(framed / line + 1);
        let text = &text[..framed];
        let parts = in_parts(text).unwrap_or_else(|| panic!("lines of {line}"));
        let said: String = parts
            .iter()
            .map(|p| p.split_once('\n').unwrap().1)
            .collect();
        assert!(
            said == text && parts.iter().all(|p| p.len() < 9_800),
            "{line}"
        );
    }
    let lines = format!("{}\n", "y".repeat(5_999)).repeat(3);
    let parts = in_parts(&lines).unwrap();
    assert!(parts.len() == 3 && parts.iter().all(|p| p.ends_with('\n')));
    assert_eq!(in_parts(&"y".repeat(80_000)), None);
    let mut s = Sdk {
        restore: Some(Restore {
            token: "t".into(),
            ..Restore::default()
        }),
        ..Sdk::default()
    };
    let told = s.answer_restore("t", Some(&"y".repeat(80_000)));
    assert!(matches!(told, Handed::Nothing(why) if why.contains("too long")));
}

/// What was announced for a prompt that waits goes with that prompt: neither a
/// hook of the native turn before it nor a message that is not given takes it.
/// With nothing waiting, a text that is not given leaves nothing.
#[test]
fn what_was_announced_goes_with_its_text() {
    let shown = || Some(("Do it".to_string(), "own"));
    let mut sdk = Sdk {
        route: shown(),
        held: Some(("Do it".into(), json!({}))),
        ..Sdk::default()
    };
    sdk.withhold();
    assert!(sdk.held.is_some() && sdk.route == shown());
    sdk.process_ended();
    assert!(sdk.held.is_none() && sdk.route.is_none());
    sdk.route = shown();
    sdk.withhold();
    assert_eq!(sdk.route, None);
}

/// What the model writes between its tool calls comes as a `thinking` block
/// with text, and its reasoning as one without (Opus 5.5 on): the first is
/// words to the person, beside the answer, and the second is never told.
#[test]
fn a_note_between_tool_calls_is_words_and_the_reasoning_is_not() {
    let shown = |display: Option<&str>, content: serde_json::Value| -> Vec<String> {
        let mut sdk = Sdk::default();
        let v = json!({ "type": "assistant", "parent_tool_use_id": null, "thinking_display": display,
            "message": { "id": "m1", "model": "fixture", "content": content } });
        (sdk.frame(&v, None).into_iter())
            .filter_map(|n| match n {
                Native::Aside(t) => Some(format!("aside: {t}")),
                Native::Part(t) => Some(format!("part: {t}")),
                _ => None,
            })
            .collect()
    };
    let said = |content| shown(Some("updates"), content);
    let block = |t: &str| json!({ "type": "thinking", "thinking": t, "signature": "s" });
    // What may be a summary of the reasoning is not told, nor what nobody says.
    for display in [
        None,
        Some("summarized"),
        Some("omitted"),
        Some("highlights"),
    ] {
        let both = json!([block("I look."), { "type": "text", "text": "Done." }]);
        assert_eq!(shown(display, both), ["part: Done."], "{display:?}");
    }
    assert_eq!(said(json!([block("")])), Vec::<String>::new());
    assert_eq!(
        said(json!([block("Not yet: it comes next.\n\n")])),
        ["aside: Not yet: it comes next."]
    );
    let cut = "This part of the response was interrupted before it finished.";
    assert_eq!(said(json!([block(cut)])), Vec::<String>::new());
    assert_eq!(
        said(json!([block("I look."), { "type": "text", "text": "Done." }])),
        ["aside: I look.", "part: Done."]
    );
}

/// Only while nobody asks for summaries of the reasoning is a `thinking` block
/// with text something said: no source of ours may ask for them.
#[test]
fn no_argument_shows_the_reasoning() {
    for source in [
        include_str!("../../src/main.rs"),
        include_str!("../../src/sdk.rs"),
        include_str!("../../agent-sdk-bridge.mjs"),
    ] {
        for asks in [
            "--thinking-display",
            "showThinkingSummaries",
            "thinkingDisplay",
        ] {
            assert!(!source.contains(asks), "{asks}");
        }
    }
}
