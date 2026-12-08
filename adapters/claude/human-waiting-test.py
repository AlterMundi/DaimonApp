#!/usr/bin/env python3
"""Fixture tests of the human-waiting guard and the session's own goal hold.

Run: python3 -B adapters/claude/human-waiting-test.py
"""
import importlib.util
import io
import json
import os
import subprocess
import sys
import time
import unittest
from contextlib import contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory
from uuid import uuid4

HERE = Path(__file__).resolve().parent


def load(name, filename):
    spec = importlib.util.spec_from_file_location(name, HERE / filename)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


hook = load("human_waiting_hook", "human-waiting-hook.py")
mcp = load("code_mode_mcp", "code-mode-mcp.py")
forwarder = load("console_forwarder", "console-forwarder.py")


def marker(path, *, count=1, age=0, valid=30, human="Ana", now=None):
    now = time.time() if now is None else now
    path.write_text(json.dumps({"schema": "telecodex.human-waiting/v1", "topic": "444", "count": count,
                                "oldestCapturedAt": int(now - age), "observedAt": int(now),
                                "validUntil": int(now + valid), "human": human}))


def goal_rows(condition, met=False, sentinel=True):
    return {"type": "attachment", "uuid": str(uuid4()),
            "attachment": {"type": "goal_status", "condition": condition, "met": met, "sentinel": sentinel}}


def run_hook(mode, mark, state, event):
    out = io.StringIO()
    hook.main(["hook", mode, str(mark), str(state)], stdin=io.StringIO(json.dumps(event)), stdout=out)
    return json.loads(out.getvalue()) if out.getvalue() else None


class Guard(unittest.TestCase):
    def setUp(self):
        self.tmp = TemporaryDirectory(prefix="human-waiting-")
        self.root = Path(self.tmp.name)
        self.state = self.root / "444"
        self.state.mkdir()
        self.mark = self.root / "444.json"
        self.transcript = self.root / "native.jsonl"
        self.transcript.write_text("")

    def tearDown(self):
        self.tmp.cleanup()

    def pre(self, tool, **tool_input):
        return run_hook("pre", self.mark, self.state, {"tool_name": tool, "tool_input": tool_input})

    def stop(self):
        return run_hook("stop", self.mark, self.state, {"hook_event_name": "Stop",
                                                         "transcript_path": str(self.transcript)})

    def test_nobody_waiting_changes_nothing(self):
        self.assertIsNone(self.pre("Poll"))
        self.assertIsNone(self.stop())

    def test_a_young_wait_does_not_refuse(self):
        marker(self.mark, age=10)
        self.assertIsNone(self.pre("Poll"))

    def test_after_20_seconds_blocking_tools_are_refused_with_the_human_named(self):
        marker(self.mark, count=2, age=25)
        for tool in ("Poll", "REPL", "Bash", "Agent", "Monitor"):
            reply = self.pre(tool)
            self.assertEqual(reply["hookSpecificOutput"]["permissionDecision"], "deny", tool)
        reason = self.pre("Poll")["hookSpecificOutput"]["permissionDecisionReason"]
        self.assertTrue(reason.startswith("Ana is waiting (2 msgs, 2"), reason)
        self.assertIn("reply now, end the turn; continue work in the next turn or in subagents", reason)
        # Reading files and background launches still work before 60 s.
        self.assertIsNone(self.pre("Read", file_path="/x"))
        self.assertIsNone(self.pre("Bash", command="make", run_in_background=True))
        self.assertIsNone(self.pre("Agent", prompt="x", run_in_background=True))
        decisions = (self.state / "human-waiting-decisions.jsonl").read_text().splitlines()
        self.assertTrue(decisions and "Ana" not in decisions[0])

    def test_after_60_seconds_every_main_thread_tool_is_refused_but_subagents_continue(self):
        marker(self.mark, age=61)
        for tool in ("Read", "Edit", "Grep", "mcp__gateway__session_goal"):
            self.assertEqual(self.pre(tool)["hookSpecificOutput"]["permissionDecision"], "deny")
        self.assertEqual(self.pre("Bash", command="x", run_in_background=True)
                         ["hookSpecificOutput"]["permissionDecision"], "deny")
        sub = run_hook("pre", self.mark, self.state, {"tool_name": "Bash", "agent_id": "a1", "tool_input": {}})
        self.assertIsNone(sub)

    def test_a_stale_marker_from_a_stopped_gateway_never_refuses(self):
        marker(self.mark, age=500, valid=-1)
        self.assertIsNone(self.pre("Poll"))
        self.assertIsNone(self.stop())

    def test_stop_without_a_goal_never_changes_the_stop(self):
        marker(self.mark, age=100)
        self.assertIsNone(self.stop())

    def test_stop_with_an_active_goal_yields_and_never_continues(self):
        marker(self.mark, age=3)
        self.transcript.write_text(json.dumps(goal_rows("ship it")) + "\n")
        reply = self.stop()
        self.assertEqual(reply["continue"], False)
        self.assertNotIn("decision", reply)  # never "block": a block would continue the turn
        self.assertTrue(reply["stopReason"].startswith(hook.GUARD_PREFIX))
        # A met goal is no longer active.
        self.transcript.write_text(json.dumps(goal_rows("ship it")) + "\n"
                                   + json.dumps(goal_rows("ship it", met=True, sentinel=False)) + "\n")
        self.assertIsNone(self.stop())

    def test_own_goal_hold_applies_without_anybody_waiting_and_goes_stale_with_a_new_goal(self):
        self.transcript.write_text(json.dumps(goal_rows("ship it")) + "\n")
        (self.state / "own-goal.json").write_text(json.dumps({"action": "pause", "condition": "ship it",
                                                              "operation": "o"}))
        reply = self.stop()
        self.assertEqual(reply["continue"], False)
        self.assertIn("held by the session itself (pause)", reply["stopReason"])
        self.transcript.write_text(json.dumps(goal_rows("another goal")) + "\n")
        self.assertIsNone(self.stop())
        self.assertFalse((self.state / "own-goal.json").exists())

    def test_installed_hooks_run_no_interpreter_when_nobody_waits(self):
        sys.modules.pop("console_worker", None)
        try:
            worker = load("console_worker", "console-worker.py")
        except Exception as error:  # noqa: BLE001
            self.skipTest(f"console worker not importable here: {error}")
        settings = worker.hooks_settings(self.state, None, str(self.root))
        pre = settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"]
        stop = settings["hooks"]["Stop"][-1]["hooks"][0]["command"]
        self.assertIn(str(self.mark), pre)
        self.assertIn("own-goal.json", stop)
        event = json.dumps({"tool_name": "Poll", "tool_input": {}})
        quiet = subprocess.run(pre, shell=True, input=event, capture_output=True, text=True, timeout=10)
        self.assertEqual((quiet.returncode, quiet.stdout), (0, ""))
        marker(self.mark, age=30)
        # The stable adapter link points at this release.
        refused = subprocess.run(pre, shell=True, input=event, capture_output=True, text=True, timeout=10)
        self.assertEqual(json.loads(refused.stdout)["hookSpecificOutput"]["permissionDecision"], "deny")
        # Only the logging hook and the guard; nothing ever blocks a Stop.
        self.assertEqual(len(settings["hooks"]["Stop"]), 2)


class Terminal(unittest.TestCase):
    def test_a_guard_stop_closes_the_retained_terminal(self):
        try:
            worker = load("console_worker_terminal", "console-worker.py")
        except Exception as error:  # noqa: BLE001
            self.skipTest(f"console worker not importable here: {error}")
        with TemporaryDirectory(prefix="claude-guard-terminal-") as root:
            path = Path(root) / "native.jsonl"
            native, original, first, answer, feedback, status, summary, paused = [str(uuid4()) for _ in range(8)]
            rows = [
                dict(type="user", uuid=first, message={"content": f"[Gateway original {original}]\nWork."}),
                dict(type="assistant", uuid=answer, parentUuid=first,
                     message={"content": "Native reply", "stop_reason": "end_turn"}),
                dict(type="user", uuid=feedback, parentUuid=answer, isMeta=True,
                     message={"content": "Stop hook feedback: goal not met"}),
                dict(type="attachment", uuid=status, parentUuid=feedback,
                     attachment={"type": "goal_status", "met": False, "condition": "c"}),
                dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=status,
                     preventedContinuation=True, stopReason="[human-waiting guard] Ana is waiting"),
                dict(type="system", subtype="informational", uuid=paused, parentUuid=summary,
                     content="Goal paused"),
            ]
            path.write_text("".join(json.dumps(dict(sessionId=native, **row)) + "\n" for row in rows))
            path.chmod(0o600)
            result = worker.retained_terminal_receipt(path, native, original)
            self.assertEqual((result["answerId"], result["terminalId"], result["text"]),
                             (answer, summary, "Native reply"))
            self.assertTrue(worker.guard_stop_summary(rows[4] | {"sessionId": native}, native))
            other = dict(rows[4], stopReason="another hook")
            self.assertFalse(worker.guard_stop_summary(other))


class OwnGoal(unittest.TestCase):
    def setUp(self):
        self.tmp = TemporaryDirectory(prefix="own-goal-")
        self.state = Path(self.tmp.name)
        self.transcript = self.state / "native.jsonl"
        self.transcript.write_text(json.dumps(goal_rows("ship it")) + "\n")
        (self.state / "transcript-path").write_text(str(self.transcript))
        self.sock = self.state / "controller.sock"  # absent: no Gateway turn

    def tearDown(self):
        self.tmp.cleanup()

    def call(self, **arguments):
        result = mcp.call(self.sock, {"name": "session_goal", "arguments": arguments})
        return json.loads(result["content"][0]["text"])

    def test_without_a_gateway_turn_the_session_pauses_resumes_and_clears_its_own_goal(self):
        self.assertEqual(self.call(action="status"), {"kind": "own_goal_status", "condition": "ship it",
                                                      "hold": None})
        paused = self.call(action="pause")
        self.assertTrue(paused["applied"])
        hold = json.loads((self.state / "own-goal.json").read_text())
        self.assertEqual((hold["action"], hold["condition"], hold["via"]), ("pause", "ship it", "local"))
        self.assertTrue(self.call(action="resume")["applied"])
        self.assertTrue(self.call(action="clear")["applied"])
        self.assertEqual(json.loads((self.state / "own-goal.json").read_text())["action"], "clear")
        self.assertTrue(self.call(action="set", condition="new goal")["applied"])

    def test_nothing_to_pause_is_said_plainly(self):
        self.transcript.write_text("")
        self.assertEqual(self.call(action="pause")["reason"], "no_active_native_goal")

    def test_another_topic_still_needs_a_gateway_turn(self):
        with self.assertRaises(mcp.NotSent):
            mcp.call(self.sock, {"name": "session_goal", "arguments": {"action": "clear", "selector": "t9"}})


class FakeConsole:
    def __init__(self, screen):
        self.screen_text, self.typed = screen, []

    def screen(self):
        return self.screen_text

    def type(self, text):
        self.typed.append(text)


@contextmanager
def free(_state):
    yield True


@contextmanager
def busy(_state):
    yield False


class Forwarder(unittest.TestCase):
    IDLE = "some output\n────\n❯ \n────\n  ? for shortcuts"

    def setUp(self):
        self.tmp = TemporaryDirectory(prefix="own-goal-forward-")
        self.state = Path(self.tmp.name)
        self.sent = []

    def tearDown(self):
        self.tmp.cleanup()

    def send(self, gateway, config, chat, thread, source, text):
        self.sent.append((source, text))
        return True

    def hold(self, **fields):
        (self.state / "own-goal.json").write_text(json.dumps({"operation": "op1", "via": "local", **fields}))

    def step(self, rows=(), console=None, lock=free):
        forwarder.own_goal_step(self.state, list(rows), "1", "2", "gw", "cfg", send=self.send,
                                console=console, lock=lock)

    def test_clear_is_announced_typed_when_idle_and_confirmed(self):
        self.hold(action="clear", condition="ship it")
        console = FakeConsole("working… (esc to interrupt)")
        self.step(console=console)
        self.assertEqual([text for _, text in self.sent], ["Cleared its own goal."])
        self.assertEqual(console.typed, [])  # busy: nothing typed
        console.screen_text = self.IDLE
        self.step(console=console, lock=busy)
        self.assertEqual(console.typed, [])  # a Gateway turn holds the writer lease
        self.step(console=console)
        self.assertEqual(console.typed, ["/goal clear"])
        self.step([goal_rows("ship it", met=True, sentinel=True)], console=console)
        self.assertFalse((self.state / "own-goal.json").exists())
        self.assertEqual(len(self.sent), 1)  # announced once

    def test_a_draft_in_the_composer_is_never_overwritten(self):
        self.hold(action="set", condition=None, newCondition="new goal")
        console = FakeConsole("────\n❯ half typed by a human\n────")
        self.step(console=console)
        self.assertEqual(console.typed, [])

    def test_nothing_is_typed_while_a_gateway_turn_is_active(self):
        self.hold(action="clear", condition="c")
        (self.state / "turn-active").write_text("x")
        console = FakeConsole(self.IDLE)
        self.step(console=console)
        self.assertEqual(console.typed, [])

    def test_a_change_gateway_took_is_neither_typed_nor_announced_here(self):
        self.hold(action="clear", condition="c", via="gateway")
        console = FakeConsole(self.IDLE)
        self.step(console=console)
        self.assertEqual((console.typed, self.sent), ([], []))

    def test_pause_is_announced_and_resume_removes_the_hold(self):
        self.hold(action="pause", condition="c")
        self.step(console=FakeConsole(self.IDLE))
        self.assertEqual(self.sent[-1][1], "Paused its own goal; continuations are held.")
        self.hold(action="resume", condition="c", operation="op2")
        self.step(console=FakeConsole(self.IDLE))
        self.assertFalse((self.state / "own-goal.json").exists())

    def test_a_guard_stop_outside_a_turn_is_posted_once(self):
        row = {"type": "system", "subtype": "stop_hook_summary", "uuid": str(uuid4()),
               "preventedContinuation": True, "stopReason": "[human-waiting guard] Ana is waiting (1 msg, 30s)"}
        self.assertTrue(forwarder.guard_notice(row).startswith("Goal continuation held. Ana is waiting"))
        self.assertIsNone(forwarder.guard_notice(dict(row, stopReason="other")))


if __name__ == "__main__":
    unittest.main()
