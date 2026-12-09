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


def transcript():
    """Two agents and two commands launched; one of each ends; one launch fails."""
    rows = [
        use("t1", "Agent", "2026-12-09T10:00:00Z", description="Review the parser", run_in_background=True),
        result("t1", "2026-12-09T10:00:01Z", {"isAsync": True, "status": "async_launched",
                                              "agentId": "a111", "description": "Review the parser"}),
        use("t2", "Bash", "2026-12-09T10:01:00Z", command="cargo build", description="Build the\nworkspace",
            run_in_background=True),
        result("t2", "2026-12-09T10:01:02Z", {"stdout": "", "backgroundTaskId": "b222"}),
        use("t3", "Agent", "2026-12-09T10:02:00Z", description="Write the docs " + "x" * 120,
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
    return rows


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

    def write_console(self, root, rows):
        state = root / "28"
        state.mkdir()
        path = root / "projects" / (NATIVE + ".jsonl")
        path.parent.mkdir()
        # Compact, as Claude Code writes it; the last line is still being written.
        path.write_text("".join(json.dumps(row, separators=(",", ":")) + "\n" for row in rows) + '{"partial":')
        (state / "native-session").write_text(NATIVE + "\n")
        (state / "transcript-path").write_text(str(path))
        return state

    def test_observe_bounds_the_list_and_counts_the_rest(self):
        rows = []
        for index in range(13):
            rows.append(use(f"u{index}", "Agent", "2026-12-09T09:00:00Z", description=f"Task {index}"))
            rows.append(result(f"u{index}", f"2026-12-09T09:{index:02d}:00Z",
                               {"status": "async_launched", "agentId": f"agent{index}"}))
        with tempfile.TemporaryDirectory() as temporary:
            state = self.write_console(Path(temporary), rows)
            seen = []
            value = background.observe(state, alive=lambda topic: seen.append(topic) or True)
            self.assertEqual(seen, ["28"])
            self.assertEqual(value["schema"], "dm.claude.background/v1")
            self.assertTrue(value["resident"])
            self.assertEqual(value["sessionId"], NATIVE)
            self.assertEqual(len(value["items"]), 10)
            self.assertEqual(value["overflow"], 3)
            self.assertEqual(value["items"][0]["description"], "Task 0")
            self.assertNotIn("agent0", json.dumps(value))
            # An unchanged transcript is read once by a long-lived reader.
            cache = {}
            first = background.observe(state, alive=lambda topic: True, cache=cache)
            path = Path((state / "transcript-path").read_text())
            original = background.read_rows
            background.read_rows = lambda _: self.fail("an unchanged transcript was read again")
            try:
                self.assertEqual(background.observe(state, alive=lambda topic: True, cache=cache), first)
            finally:
                background.read_rows = original
            with path.open("a") as stream:
                stream.write("\n")
            self.assertEqual(background.observe(state, alive=lambda topic: True, cache=cache), first)

    def test_a_stopped_or_mismatched_console_reports_nothing(self):
        with tempfile.TemporaryDirectory() as temporary:
            state = self.write_console(Path(temporary), transcript())
            self.assertEqual(background.observe(state, alive=lambda topic: False)["items"], [])
            self.assertFalse(background.observe(state, alive=lambda topic: False)["resident"])
            (state / "native-session").write_text("1f0e6a52-3c38-4f57-9d0a-7b8a1c2d3e4f")
            self.assertEqual(background.observe(state, alive=lambda topic: True)["items"], [])
            (state / "native-session").unlink()
            self.assertEqual(background.observe(state, alive=lambda topic: True)["items"], [])


if __name__ == "__main__":
    unittest.main()
