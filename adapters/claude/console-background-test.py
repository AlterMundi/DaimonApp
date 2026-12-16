#!/usr/bin/env python3
"""Background work read from a synthetic console transcript. No console or model."""
import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location("background", Path(__file__).with_name("console-background.py"))
background = importlib.util.module_from_spec(spec)
spec.loader.exec_module(background)

NATIVE = "627b6f7e-50a1-46ad-90d2-684c5faf97c3"


def use(ident, name, at, **arguments):
    return {"type": "assistant", "timestamp": at, "message": {"content": [
        {"type": "tool_use", "id": ident, "name": name, "input": arguments}]}}


def result(ident, at, value, error=False):
    return {"type": "user", "timestamp": at, "toolUseResult": value, "message": {"content": [
        {"type": "tool_result", "tool_use_id": ident, "content": "launched", "is_error": error}]}}


def notice(task, status, at):
    return {"type": "user", "timestamp": at, "message": {"content": (
        f"<task-notification>\n<task-id>{task}</task-id>\n<status>{status}</status>\n"
        "<summary>Background work finished</summary>\n</task-notification>")}}


def reply(at):
    return {"type": "assistant", "timestamp": at, "message": {"stop_reason": "end_turn",
                                                              "content": [{"type": "text", "text": "Done."}]}}


def agent(ident, at, text):
    return [use(ident, "Agent", at, description=text, run_in_background=True),
            result(ident, at, {"status": "async_launched", "agentId": "agent-" + ident})]


def transcript():
    """Two agents and two commands launched; one of each ends; one launch fails."""
    return [
        use("t1", "Agent", "2026-12-09T10:00:00Z", description="Review the parser", run_in_background=True),
        result("t1", "2026-12-09T10:00:01Z", {"isAsync": True, "status": "async_launched",
                                              "agentId": "a111", "description": "Review the parser"}),
        use("t2", "Bash", "2026-12-09T10:01:00Z", command="cargo build", description="Build the\nworkspace",
            run_in_background=True),
        result("t2", "2026-12-09T10:01:02Z", {"stdout": "", "backgroundTaskId": "b222"}),
        use("t3", "Agent", "2026-12-09T10:02:00Z", description="Write the docs " + "x " * 60,
            run_in_background=True),
        result("t3", "2026-12-09T10:02:01Z", {"status": "async_launched", "agentId": "a333"}),
        use("t4", "Bash", "2026-12-09T10:03:00Z", command="sleep 900", run_in_background=True),
        result("t4", "2026-12-09T10:03:01Z", {"backgroundTaskId": "b444"}),
        use("t5", "Agent", "2026-12-09T10:04:00Z", description="Refused", run_in_background=True),
        result("t5", "2026-12-09T10:04:01Z", {"status": "async_launched", "agentId": "a555"}, error=True),
        reply("2026-12-09T10:05:00Z"),
        notice("a111", "completed", "2026-12-09T10:20:00Z"),
        use("t6", "KillShell", "2026-12-09T10:21:00Z", shell_id="b444"),
        result("t6", "2026-12-09T10:21:01Z", {"message": "killed"}),
        # A subagent's own records never describe the console's work.
        dict(result("t9", "2026-12-09T10:22:00Z", {"status": "async_launched", "agentId": "a999"}),
             isSidechain=True),
    ]


def compact(rows):
    """As Claude Code writes it."""
    return "".join(json.dumps(row, separators=(",", ":")) + "\n" for row in rows)


class BackgroundWork(unittest.TestCase):
    def test_running_work_is_launched_and_not_yet_ended(self):
        items, last_reply = background.background_items(transcript())
        self.assertEqual([item["kind"] for item in items], ["shell", "agent"])
        self.assertEqual(items[0]["description"], "Build the workspace")
        self.assertTrue(items[1]["description"].startswith("Write the docs "))
        self.assertLessEqual(len(items[1]["description"]), background.DESCRIPTION_CHARS)
        self.assertTrue(items[1]["description"].endswith("…"))
        self.assertEqual(items[0]["startedAt"], background.seconds("2026-12-09T10:01:02Z"))
        self.assertEqual(last_reply - items[0]["startedAt"], 238)

    def test_a_still_running_notice_keeps_the_work(self):
        items, _ = background.background_items([*transcript(), notice("b222", "running", "2026-12-09T10:30:00Z")])
        self.assertEqual(len(items), 2)
        items, _ = background.background_items([*transcript(), notice("b222", "failed", "2026-12-09T10:30:00Z")])
        self.assertEqual([item["kind"] for item in items], ["agent"])

    def test_descriptions_never_carry_paths_addresses_or_secrets(self):
        cases = {
            "Build /srv/work/app and ~/notes": "Build [path] and [path]",
            "Copy logs to ~ then ./out/x": "Copy logs to [path] then [path]",
            "Ask someone@example.org about it": "Ask [address] about it",
            "Probe 10.1.2.3:8080 and fe80::1": "Probe [address] and [address]",
            "Deploy to build.example.internal": "Deploy to [address]",
            "Check gateway.local health": "Check [address] health",
            "Fetch https://example.test/a?b=c now": "Fetch [link] now",
            "Rotate token Zq9xV2mK7pL4nR8tW3yB6cH1dF5g": "Rotate token [id]",
            "Inspect 627b6f7e-50a1-46ad-90d2-684c5faf97c3": "Inspect [id]",
            "Message chat 1234567890": "Message chat [id]",
            "Review src/app.rs and README.md": "Review src/app.rs and README.md",
        }
        for raw, shown in cases.items():
            self.assertEqual(background.description(raw, "agent"), shown, raw)
        for raw in ("/srv/work/app", "~/x 10.0.0.1", "a1b2c3d4e5f6a7b8c9d0", "", "   "):
            self.assertEqual(background.description(raw, "command"), "command", raw)

    def test_work_launched_before_a_resume_restart_is_not_running(self):
        tracker = background.Tracker()
        tracker.feed(agent("old", "2026-12-09T10:00:00Z", "Earlier process work"))
        restarted = background.seconds("2026-12-09T11:00:00Z")
        tracker.feed(agent("new", "2026-12-09T11:05:00Z", "Current process work"))
        self.assertEqual(len(tracker.items()), 2)
        self.assertEqual([item["description"] for item in tracker.items(since=restarted)], ["Current process work"])
        # A launch the new process records right at its start is its own.
        tracker.feed(agent("edge", "2026-12-09T10:59:59Z", "At start"))
        self.assertIn("At start", [item["description"] for item in tracker.items(since=restarted)])

    def write_console(self, root, rows):
        state = root / "28"
        state.mkdir()
        path = root / "projects" / (NATIVE + ".jsonl")
        path.parent.mkdir()
        path.write_text(compact(rows) + '{"partial":')
        (state / "native-session").write_text(NATIVE + "\n")
        (state / "transcript-path").write_text(str(path))
        return state, path

    def test_observe_bounds_the_list_and_counts_the_rest(self):
        rows = []
        for index in range(13):
            rows.extend(agent(f"u{index}", f"2026-12-09T09:{index:02d}:00Z", f"Task {index}"))
        with tempfile.TemporaryDirectory() as temporary:
            state, _ = self.write_console(Path(temporary), rows)
            seen = []
            value = background.observe(state, process=lambda topic, native: seen.append((topic, native)) or 0)
            self.assertEqual(seen, [("28", NATIVE)])
            self.assertEqual(value["schema"], "dm.claude.background/v1")
            self.assertTrue(value["resident"])
            self.assertEqual(value["sessionId"], NATIVE)
            self.assertEqual(len(value["items"]), 10)
            self.assertEqual(value["overflow"], 3)
            self.assertEqual(value["items"][0]["description"], "Task 0")
            self.assertNotIn("agent-u0", json.dumps(value))

    def test_a_task_stop_result_row_without_markers_ends_the_work(self):
        # The result row of a TaskStop as Claude Code writes it (2026-12, task id
        # and command replaced): no marker, only the stop call's tool_use_id.
        launch = [use("toolu_launch", "Bash", "2026-12-16T09:33:00Z", command="rg astra",
                      description="Find how Astra was invoked before", run_in_background=True),
                  result("toolu_launch", "2026-12-16T09:33:01Z", {"stdout": "", "backgroundTaskId": "bmi90tcb8"})]
        stop = use("toolu_stop", "TaskStop", "2026-12-16T09:40:00Z", task_id="bmi90tcb8")
        stopped = {"type": "user", "timestamp": "2026-12-16T09:40:01Z", "isSidechain": False,
                   "toolUseResult": {"message": "Successfully stopped task: bmi90tcb8 (rg astra)",
                                     "task_id": "bmi90tcb8", "task_type": "local_bash", "command": "rg astra"},
                   "message": {"role": "user", "content": [
                       {"type": "tool_result", "tool_use_id": "toolu_stop", "content": "", "is_error": False}]}}
        line = compact([stopped]).encode()
        self.assertFalse(any(marker in line for marker in background.MARKERS))
        rows = background.parse(compact([*launch, stop, stopped]).encode())
        self.assertEqual(background.background_items(rows)[0], [])
        # Without the stop call seen first, the bare result row is still skipped.
        self.assertEqual(background.parse(line), [])
        # Stop call and result in two separate readings of one long-lived reader.
        with tempfile.TemporaryDirectory() as temporary:
            state, path = self.write_console(Path(temporary), [*launch, stop])
            cache, started = {}, lambda topic, native: 0
            self.assertEqual(len(background.observe(state, process=started, cache=cache)["items"]), 1)
            with path.open("a") as stream:
                stream.write('"x"}\n' + compact([stopped]))
            self.assertEqual(background.observe(state, process=started, cache=cache)["items"], [])

    def test_a_long_lived_reader_reads_only_what_was_appended(self):
        with tempfile.TemporaryDirectory() as temporary:
            state, path = self.write_console(Path(temporary), agent("a", "2026-12-09T09:00:00Z", "First task"))
            cache, started = {}, lambda topic, native: 0
            first = background.observe(state, process=started, cache=cache)
            self.assertEqual([item["description"] for item in first["items"]], ["First task"])
            reader = cache[str(state)]
            consumed = reader.offset
            self.assertEqual(consumed, path.stat().st_size - len('{"partial":'))
            parsed = []
            original = background.parse
            background.parse = lambda raw, *rest: parsed.append(len(raw)) or original(raw, *rest)
            try:
                self.assertEqual(background.observe(state, process=started, cache=cache), first)
                self.assertEqual(parsed, [])  # Nothing complete was appended.
                with path.open("a") as stream:
                    stream.write('"x"}\n' + compact([notice("agent-a", "completed", "2026-12-09T09:30:00Z"),
                                                     *agent("b", "2026-12-09T09:31:00Z", "Second task")]))
                later = background.observe(state, process=started, cache=cache)
            finally:
                background.parse = original
            self.assertEqual([item["description"] for item in later["items"]], ["Second task"])
            self.assertEqual(len(parsed), 1)
            self.assertEqual(parsed[0], path.stat().st_size - consumed)
            # A rewritten (shorter) transcript is read again from its start.
            path.write_text(compact(agent("c", "2026-12-09T09:40:00Z", "Third task")))
            self.assertEqual([item["description"] for item in
                              background.observe(state, process=started, cache=cache)["items"]], ["Third task"])

    def test_the_first_reading_takes_only_the_tail(self):
        with tempfile.TemporaryDirectory() as temporary:
            rows = [*agent("a", "2026-12-09T09:00:00Z", "Too old to read"), *agent("b", "2026-12-09T09:01:00Z", "Recent")]
            state, path = self.write_console(Path(temporary), rows)
            original = background.READ_BYTES
            background.READ_BYTES = len(compact(agent("b", "2026-12-09T09:01:00Z", "Recent"))) + 20
            try:
                value = background.observe(state, process=lambda topic, native: 0)
            finally:
                background.READ_BYTES = original
            self.assertEqual([item["description"] for item in value["items"]], ["Recent"])

    def test_a_stopped_or_mismatched_console_reports_nothing(self):
        with tempfile.TemporaryDirectory() as temporary:
            state, _ = self.write_console(Path(temporary), transcript())
            self.assertEqual(background.observe(state, process=lambda topic, native: None)["items"], [])
            self.assertFalse(background.observe(state, process=lambda topic, native: None)["resident"])
            (state / "native-session").write_text("1f0e6a52-3c38-4f57-9d0a-7b8a1c2d3e4f")
            self.assertEqual(background.observe(state, process=lambda topic, native: 0)["items"], [])
            (state / "native-session").unlink()
            self.assertEqual(background.observe(state, process=lambda topic, native: 0)["items"], [])


if __name__ == "__main__":
    unittest.main()
