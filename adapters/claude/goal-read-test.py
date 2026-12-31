#!/usr/bin/env python3
"""The Claude native goal read: unknown unless the transcript positively shows the state.

Run: python3 -B adapters/claude/goal-read-test.py
"""
import contextlib
import importlib.util
import io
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
        consoles = Path(self.tmp.name) / "consoles"
        consoles.mkdir(exist_ok=True)
        return goal_read.read(self.projects, SESSION, state, consoles)["goal"]

    def console(self, hold=None):
        state = Path(self.tmp.name) / "consoles" / "7"
        state.mkdir(parents=True, exist_ok=True)
        (state / "native-session").write_text(SESSION + "\n")
        if hold is not None:
            (state / "own-goal.json").write_text(json.dumps(hold))
        return state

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

    def test_of_several_transcripts_the_one_named_is_read_with_the_same_checks(self):
        path = self.write([status("a", met=False, sentinel=True), status("b", met=True, sentinel=True)])
        copy = self.projects / "another" / path.name
        copy.parent.mkdir()
        copy.write_bytes(path.read_bytes().splitlines(keepends=True)[0])

        def main(*more):
            out = io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
                return goal_read.main(["--projects", str(self.projects), *more, SESSION]), json.loads(out.getvalue())
        self.assertEqual(main(), (1, {}))
        code, reads = main("--transcript", f"{SESSION}={path}")
        self.assertEqual((code, reads[SESSION]["goal"]["status"]), (0, "cleared"))
        # One of another place or session is not taken, and the one named has to be readable like any.
        apart = Path(self.tmp.name) / path.name
        apart.write_bytes(path.read_bytes())
        foreign = copy.with_name("another.jsonl")
        foreign.write_bytes(path.read_bytes())
        for other in (apart, foreign, path.with_name("missing.jsonl")):
            self.assertEqual(main("--transcript", f"{SESSION}={other}"), (1, {}), other)
        path.write_bytes(path.read_bytes() + b'{"type": "attach')
        self.assertEqual(main("--transcript", f"{SESSION}={path}"), (1, {}))
        path.write_text(json.dumps({"type": "user", "sessionId": "another"}) + "\n")
        self.assertEqual(main("--transcript", f"{SESSION}={path}"), (1, {}))

    def test_set_evaluated_and_completed(self):
        self.console()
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
        self.console()
        self.write([status("a", met=False, sentinel=True), status("b", met=True, sentinel=True)])
        self.assertEqual(self.read()["status"], "cleared")
        self.write([status("a", met=False, sentinel=True), status("b", met=False, failed=True)])
        self.assertEqual(self.read()["status"], "failed")
        side = status("b", met=True)
        side["isSidechain"] = True
        self.write([status("a", met=False, sentinel=True), side])
        self.assertEqual(self.read()["status"], "active")

    def test_the_sessions_own_pause_hold(self):
        rows = [status("a", met=False, sentinel=True)]
        path = self.write(rows)
        hold = {"action": "pause", "goalId": "a", "offset": path.stat().st_size, "operation": "op"}
        state = self.console(hold)
        before = (state / "own-goal.json").read_bytes()
        self.assertEqual(self.read()["status"], "paused")  # Located by native-session.
        self.assertEqual(self.read(state)["status"], "paused")
        (state / "own-goal.json").write_text(json.dumps({**hold, "goalId": "other"}))
        self.assertEqual(self.read()["status"], "active")
        (state / "own-goal.json").write_bytes(before)
        (state / "own-goal.json").chmod(0o000)
        if not __import__("os").access(state / "own-goal.json", __import__("os").R_OK):
            with self.assertRaises(goal_read.Unreadable):
                self.read()
        (state / "own-goal.json").chmod(0o600)
        self.assertEqual((state / "own-goal.json").read_bytes(), before, "the read never rewrites the hold")

    def test_an_explicit_state_directory_must_be_this_sessions(self):
        path = self.write([status("a", met=False, sentinel=True)])
        state = self.console({"action": "pause", "goalId": "a", "offset": path.stat().st_size})
        self.assertEqual(self.read()["status"], "paused")
        with self.assertRaises(goal_read.Unreadable):
            self.read(Path(self.tmp.name) / "nowhere")
        other = Path(self.tmp.name) / "other-console"
        other.mkdir()
        (other / "native-session").write_text("another-session\n")
        with self.assertRaises(goal_read.Unreadable):
            self.read(other)
        self.assertEqual(self.read(state)["status"], "paused")

    def test_a_human_message_after_the_pause_ends_it_as_in_the_hook(self):
        path = self.write([status("a", met=False, sentinel=True)])
        hold = {"action": "pause", "goalId": "a", "offset": path.stat().st_size, "operation": "op"}
        state = self.console(hold)
        before = (state / "own-goal.json").read_bytes()
        self.write([status("a", met=False, sentinel=True),
                    {"type": "user", "sessionId": SESSION, "message": {"content": "Next, please"}}])
        goal = {"id": "a"}
        self.assertFalse(goal_read.HOOK.hold_current(hold, goal, str(path)))
        self.assertEqual(self.read()["status"], "active")
        self.assertEqual((state / "own-goal.json").read_bytes(), before, "the read never removes the hold")

    def test_an_active_goal_without_its_console_state_is_unknown(self):
        self.write([status("a", met=False, sentinel=True)])
        with self.assertRaises(goal_read.Unreadable):
            self.read()
        self.write([status("a", met=False, sentinel=True), status("b", met=True)])
        self.assertEqual(self.read()["status"], "complete")  # Ended: no pause to rule out.

    def test_the_goal_of_an_earlier_session_needs_no_console(self):
        self.write([status("a", met=False, sentinel=True)])
        self.assertEqual(goal_read.read(self.projects, SESSION, consoles=self.projects / 'none', earlier=True)["goal"]["status"], "active")


if __name__ == "__main__":
    unittest.main()
