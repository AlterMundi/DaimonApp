#!/usr/bin/env python3
"""The Claude native goal read: unknown unless the transcript positively shows the state.

Run: python3 -B adapters/claude/goal-read-test.py
"""
import importlib.util
import json
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("goal_read", HERE / "goal-read.py")
goal_read = importlib.util.module_from_spec(spec)
spec.loader.exec_module(goal_read)

SESSION = "fb746486-cca8-4ce7-8286-ddff7e811e96"


def status(uuid, **fields):
    return {"type": "attachment", "uuid": uuid, "sessionId": SESSION,
            "attachment": {"type": "goal_status", "condition": "Ship it", **fields}}


class GoalRead(unittest.TestCase):
    def setUp(self):
        self.tmp = TemporaryDirectory()
        self.projects = Path(self.tmp.name) / "projects"
        (self.projects / "topic").mkdir(parents=True)

    def tearDown(self):
        self.tmp.cleanup()

    def write(self, rows, tail=b""):
        path = self.projects / "topic" / f"{SESSION}.jsonl"
        path.write_bytes(b"".join(json.dumps(r).encode() + b"\n" for r in rows) + tail)
        return path

    def read(self, state=None):
        return goal_read.read(self.projects, SESSION, state)["goal"]

    def test_no_goal_only_from_a_complete_transcript_of_the_session(self):
        self.write([{"type": "user", "sessionId": SESSION, "message": {"content": "hi"}}])
        self.assertIsNone(self.read())

    def test_missing_partial_or_foreign_transcripts_are_unknown(self):
        with self.assertRaises(goal_read.Unreadable):
            self.read()
        self.write([{"type": "user", "sessionId": SESSION}], tail=b'{"type": "attach')
        with self.assertRaises(goal_read.Unreadable):
            self.read()
        self.write([{"type": "user", "sessionId": "another"}])
        with self.assertRaises(goal_read.Unreadable):
            self.read()

    def test_set_evaluated_and_completed(self):
        self.write([status("a", met=False, sentinel=True)])
        self.assertEqual(self.read()["status"], "active")
        self.write([status("a", met=False, sentinel=True), status("b", met=False, reason="not yet")])
        goal = self.read()
        self.assertEqual((goal["status"], goal["id"], goal["objective"]), ("active", "a", "Ship it"))
        self.write([status("a", met=False, sentinel=True),
                    status("b", met=True, iterations=3, durationMs=28537, tokens=2674)])
        goal = self.read()
        self.assertEqual((goal["status"], goal["tokensUsed"], goal["timeUsedSeconds"]), ("complete", 2674, 28))

    def test_cleared_failed_and_sidechain(self):
        self.write([status("a", met=False, sentinel=True), status("b", met=True, sentinel=True)])
        self.assertEqual(self.read()["status"], "cleared")
        self.write([status("a", met=False, sentinel=True), status("b", met=False, failed=True)])
        self.assertEqual(self.read()["status"], "failed")
        side = status("b", met=True)
        side["isSidechain"] = True
        self.write([status("a", met=False, sentinel=True), side])
        self.assertEqual(self.read()["status"], "active")

    def test_the_sessions_own_pause_hold(self):
        self.write([status("a", met=False, sentinel=True)])
        state = Path(self.tmp.name) / "state"
        state.mkdir()
        (state / "own-goal.json").write_text(json.dumps({"action": "pause", "goalId": "a"}))
        self.assertEqual(self.read(state)["status"], "paused")
        (state / "own-goal.json").write_text(json.dumps({"action": "pause", "goalId": "other"}))
        self.assertEqual(self.read(state)["status"], "active")
        (state / "own-goal.json").write_text("{")
        with self.assertRaises(goal_read.Unreadable):
            self.read(state)


if __name__ == "__main__":
    unittest.main()
