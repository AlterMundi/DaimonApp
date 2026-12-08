#!/usr/bin/env python3
"""Console forwarder delivery accounting, with injected Gateway failures.

No Gateway, console or model: the owner control is a fake that refuses,
times out or loses its acknowledgement on demand.
"""
import importlib.util
import json
import subprocess
import tempfile
import unittest
import uuid
from pathlib import Path

spec = importlib.util.spec_from_file_location("forwarder", Path(__file__).with_name("console-forwarder.py"))
forwarder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(forwarder)


def reply(text, ident=None, **extra):
    return dict({"type": "assistant", "uuid": ident or str(uuid.uuid4()), "isSidechain": False,
                 "message": {"stop_reason": "end_turn", "content": [{"type": "text", "text": text}]}}, **extra)


class Gateway:
    """Fake owner control. `plan` holds outcomes for successive calls:
    "ok", "refused" (non-zero exit) or "lost_ack" (accepted, reported as a failure)."""

    def __init__(self, plan=()):
        self.plan = list(plan)
        self.published = {}
        self.calls = []

    def __call__(self, gateway, config, chat, thread, source, text):
        self.calls.append(source)
        outcome = self.plan.pop(0) if self.plan else "ok"
        if outcome in ("ok", "lost_ack"):
            # Gateway deduplicates by source: a repeated source publishes once.
            self.published.setdefault(source, text)
        return outcome == "ok"


class Forwarder(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.state = Path(self.directory.name)
        self.transcript = self.state / "native.jsonl"
        self.transcript.write_text("")
        (self.state / "transcript-path").write_text(str(self.transcript))
        self.cursor = forwarder.load_state(self.state / "forwarder-cursor", self.transcript)

    def tearDown(self):
        self.directory.cleanup()

    def append(self, *rows):
        with self.transcript.open("a") as stream:
            for row in rows:
                stream.write(json.dumps(row) + "\n")

    def step(self, gateway):
        return forwarder.step(self.state, "100", "7", "gw", "cfg", None, self.cursor, self.transcript, send=gateway)

    def saved(self):
        return json.loads((self.state / "forwarder-cursor").read_text())

    def test_a_refused_post_keeps_the_reply_and_everything_after_it(self):
        first, second = reply("first"), reply("second")
        self.append(first, second)
        gateway = Gateway(["ok", "refused"])
        self.assertFalse(self.step(gateway))
        self.assertEqual(list(gateway.published.values()), ["first"])
        self.assertEqual(self.saved()["pending"], second["uuid"])
        # The cursor stays at the start of the refused reply.
        self.assertEqual(self.saved()["offset"], len(json.dumps(first)) + 1)
        self.assertTrue(self.step(gateway))
        self.assertEqual(list(gateway.published.values()), ["first", "second"])
        self.assertIsNone(self.saved()["pending"])
        self.assertEqual(self.saved()["offset"], self.transcript.stat().st_size)

    def test_a_lost_acknowledgement_is_retried_and_published_once(self):
        only = reply("answer")
        self.append(only)
        gateway = Gateway(["lost_ack"])
        self.assertFalse(self.step(gateway))
        self.assertTrue(self.step(gateway))
        self.assertEqual(gateway.calls, [only["uuid"], only["uuid"]])
        self.assertEqual(list(gateway.published.values()), ["answer"])

    def test_a_pending_reply_survives_a_turn_starting_and_a_restart(self):
        held = reply("before the turn")
        self.append(held)
        self.assertFalse(self.step(Gateway(["refused"])))
        (self.state / "turn-active").write_text("")
        # A restarted forwarder reads the same pending reply from its cursor.
        self.cursor = forwarder.load_state(self.state / "forwarder-cursor", self.transcript)
        self.append(reply("collected by the Gateway turn"))
        gateway = Gateway()
        self.assertTrue(self.step(gateway))
        self.assertEqual(list(gateway.published.values()), ["before the turn"])

    def test_a_long_reply_is_sent_whole_in_ordered_parts(self):
        text = "\n".join(f"line {index} " + "x" * 90 for index in range(120))
        long = reply(text)
        self.append(long)
        gateway = Gateway(["ok", "refused"])
        self.assertFalse(self.step(gateway))
        self.assertEqual(self.saved()["done"], 1)
        self.assertTrue(self.step(gateway))
        parts = list(gateway.published.values())
        self.assertGreater(len(parts), 2)
        self.assertTrue(all(len(part) <= forwarder.PART_CHARS for part in parts))
        self.assertEqual("".join(parts).replace("\n", ""), text.replace("\n", ""))
        sources = list(gateway.published)
        self.assertEqual(sources[0], long["uuid"])
        self.assertEqual(len(set(sources)), len(sources))
        # Part sources are stable across restarts, so a retry deduplicates.
        self.assertEqual(sources, forwarder.part_sources(long["uuid"], len(parts)))
        # The first part was not posted again after the refusal of the second.
        self.assertEqual(gateway.calls.count(long["uuid"]), 1)

    def test_replies_collected_by_a_gateway_turn_and_side_threads_are_not_forwarded(self):
        (self.state / "turn-active").write_text("")
        self.append(reply("collected"), reply("side", isSidechain=True))
        gateway = Gateway()
        self.assertTrue(self.step(gateway))
        (self.state / "turn-active").unlink()
        self.assertTrue(self.step(gateway))
        self.assertEqual(gateway.published, {})

    def test_an_old_cursor_file_is_read_and_upgraded(self):
        self.append(reply("old"))
        size = self.transcript.stat().st_size
        (self.state / "forwarder-cursor").write_text(json.dumps({"path": str(self.transcript), "offset": size}))
        cursor = forwarder.load_state(self.state / "forwarder-cursor", self.transcript)
        self.assertEqual((cursor["offset"], cursor["scanned"], cursor["pending"]), (size, size, None))
        self.assertEqual(forwarder.load_cursor(self.state / "forwarder-cursor", self.transcript), size)



# Paraphrased from the 2026-12-08 loop (no private text): a blocked native goal
# re-woke the console every few seconds with the same wait.
LOOP = [
    "Still waiting for your message and nothing is running.",
    "Still waiting for your message. Nothing is running.",
    "Still waiting for your message and nothing is running.",
    "Still waiting for your message and nothing is running.",
]


class RepeatingGateway(Gateway):
    """Fake owner control with Gateway's repetition verdicts: the third
    near-duplicate since the human last wrote, and every later one, is
    withheld and the console is asked to stop."""

    def __init__(self):
        super().__init__()
        self.streak = 0
        self.incident = str(uuid.uuid4())

    def human_writes(self):
        self.streak = 0

    def __call__(self, gateway, config, chat, thread, source, text):
        self.calls.append(source)
        self.streak += 1
        if self.streak >= 3:
            return {"queued": False, "suppressed": "repetition", "incident": self.incident, "stop_console": True}
        self.published.setdefault(source, text)
        return {"queued": True}


class Repetition(unittest.TestCase):
    setUp, tearDown = Forwarder.setUp, Forwarder.tearDown
    append, saved = Forwarder.append, Forwarder.saved

    def step(self, gateway, stops=None):
        def on_repetition(state, chat, thread, gw, cfg, incident):
            stops.append(incident)
        return forwarder.step(self.state, "100", "7", "gw", "cfg", None, self.cursor, self.transcript,
                              send=gateway, on_repetition=on_repetition)

    def test_the_third_repeat_is_withheld_the_console_stopped_and_a_human_message_resets(self):
        gateway, stops = RepeatingGateway(), []
        rows = [reply(text) for text in LOOP]
        self.append(*rows)
        self.assertTrue(self.step(gateway, stops))
        self.assertEqual(list(gateway.published.values()), LOOP[:2])
        # Withheld replies count as handled: the cursor is past all of them.
        self.assertEqual(self.saved()["offset"], self.transcript.stat().st_size)
        self.assertIsNone(self.saved()["pending"])
        self.assertEqual(stops, [gateway.incident, gateway.incident])
        # Nothing is re-sent on the next pass.
        calls = len(gateway.calls)
        self.assertTrue(self.step(gateway, stops))
        self.assertEqual(len(gateway.calls), calls)
        # The human writes; the next reply is published again.
        gateway.human_writes()
        after = reply("Back on it: here is the plan you asked for.")
        self.append(after)
        self.assertTrue(self.step(gateway, stops))
        self.assertEqual(gateway.published[after["uuid"]], after["message"]["content"][0]["text"])

    def test_a_withheld_long_reply_skips_its_remaining_parts(self):
        gateway, stops = RepeatingGateway(), []
        gateway.streak = 2
        long = reply("\n".join("line " + "x" * 90 for _ in range(120)))
        self.append(long)
        self.assertTrue(self.step(gateway, stops))
        self.assertEqual(gateway.calls, [long["uuid"]])
        self.assertEqual(gateway.published, {})

    def test_the_stop_is_answered_once_per_incident_until_the_loop_persists(self):
        outcomes, reports, clock = [], [], [1000.0]
        stop = lambda state: outcomes.append(state) or "stopped"
        report = lambda *args: reports.append(args[4:])
        now = lambda: clock[0]
        answer = forwarder.answer_repetition
        self.assertEqual(answer(self.state, "100", "7", "gw", "cfg", "i-1", stop, report, now), "stopped")
        self.assertIsNone(answer(self.state, "100", "7", "gw", "cfg", "i-1", stop, report, now))
        clock[0] += forwarder.RESTOP_SECONDS
        self.assertEqual(answer(self.state, "100", "7", "gw", "cfg", "i-1", stop, report, now), "stopped")
        self.assertEqual(answer(self.state, "100", "7", "gw", "cfg", "i-2", stop, report, now), "stopped")
        self.assertEqual(len(outcomes), 3)
        self.assertEqual(reports, [("i-1", "stopped"), ("i-1", "stopped"), ("i-2", "stopped")])


class Tmux:
    """Fake tmux: records commands; `screen` is what capture-pane shows."""

    def __init__(self, alive=True, screen="> ", fail=()):
        self.commands, self.alive, self.screen, self.fail = [], alive, screen, set(fail)

    def __call__(self, argv, **_):
        self.sockets = getattr(self, "sockets", set()) | {argv[3]}
        self.commands.append(argv[4:])
        verb = argv[4]
        code = 1 if verb in self.fail or (verb == "has-session" and not self.alive) else 0
        return subprocess.CompletedProcess(argv, code, stdout=self.screen if verb == "capture-pane" else "")


class StopConsole(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.state = Path(self.directory.name) / "63"
        self.state.mkdir()

    def tearDown(self):
        self.directory.cleanup()

    def stop(self, tmux):
        return forwarder.stop_console(self.state, run=tmux, sleep=lambda _: None)

    def test_interrupts_then_clears_the_native_goal(self):
        tmux = Tmux()
        self.assertEqual(self.stop(tmux), "stopped")
        sent = [c for c in tmux.commands if c[0] == "send-keys"]
        self.assertEqual(sent[0][-1], "Escape")
        self.assertEqual(sent[1][-1], "/goal clear")
        self.assertEqual(sent[2][-1], "Enter")
        # Only this topic's own console server is addressed.
        self.assertEqual({Path(s).name for s in tmux.sockets}, {"dm-claude-console-63"})

    def test_reports_a_console_still_working(self):
        self.assertEqual(self.stop(Tmux(screen="✻ Working… (esc to interrupt)")), "still_working")

    def test_failures_are_reported_never_raised(self):
        self.assertEqual(self.stop(Tmux(alive=False)), "console_unavailable")
        self.assertEqual(self.stop(Tmux(fail={"send-keys"})), "interrupt_failed")

        def broken(argv, **_):
            raise OSError("no tmux")
        self.assertEqual(self.stop(broken), "tmux_unavailable")

    def test_a_gateway_turn_owns_its_console(self):
        (self.state / "turn-active").write_text("")
        tmux = Tmux()
        self.assertEqual(self.stop(tmux), "gateway_turn_active")
        self.assertEqual(tmux.commands, [])


if __name__ == "__main__":
    unittest.main()
