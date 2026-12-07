#!/usr/bin/env python3
"""Console forwarder delivery accounting, with injected Gateway failures.

No Gateway, console or model: the owner control is a fake that refuses,
times out or loses its acknowledgement on demand.
"""
import importlib.util
import json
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


if __name__ == "__main__":
    unittest.main()
