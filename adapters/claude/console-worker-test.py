#!/usr/bin/env python3
"""Exercise console acknowledgements and terminal receipts without a provider."""
import importlib.util
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from uuid import uuid4

spec = importlib.util.spec_from_file_location(
    "console_worker", Path(__file__).with_name("console-worker.py"))
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)


class ConsoleReceipt(unittest.TestCase):
    def test_only_native_corrections_followed_by_answer_are_covered(self):
        for accepted in (True, False):
            with self.subTest(accepted=accepted), TemporaryDirectory() as temporary:
                root = Path(temporary)
                native, original, attempt, correction = (str(uuid4()) for _ in range(4))
                transcript = root / (native + ".jsonl")
                transcript.touch()
                body = {"fixture": "owner"}
                profile = {"workspace": temporary, "home": temporary, "topicId": "17",
                           "model": "fixture", "body": body, "codeMode": True}
                coordinates = {"schema": worker.SCHEMA, "inputId": original, "sessionId": attempt}
                frames = [
                    dict(coordinates, type="start", freshNativeSessionId=str(uuid4()),
                         resume={"sessionId": native, "scope": "current"}, topicId="17",
                         body=body, humanOriginal=True, text="Original"),
                    dict(coordinates, type="submission_decision", committed=True, steering=True,
                         observeAcceptance=True),
                    dict(coordinates, type="steer", id=correction, text="Correction"),
                ]
                frames_start = frames[0].copy()
                sent = []

                class FixtureConsole:
                    name = "fixture"
                    state = root

                    def __init__(self, topic):
                        assert topic == "17"

                    def running_session(self):
                        return native

                    def screen(self):
                        return ""

                    def server_alive(self):
                        return True

                    def paste(self, text):
                        marker = f"[Gateway original {correction}]"
                        with transcript.open("a") as out:
                            if text.startswith(marker):
                                if accepted:
                                    # Interactive Claude records an in-turn correction at
                                    # its tool boundary as a queued_command attachment.
                                    out.write(json.dumps({"type": "attachment", "attachment": {
                                        "type": "queued_command", "prompt": text}}) + "\n")
                            else:
                                out.write(json.dumps({"type": "user",
                                    "message": {"content": f"<pasted_content>{text}</pasted_content>"}}) + "\n")
                                if not text.endswith("Next original"):
                                    return
                            out.write(json.dumps({"type": "assistant", "requestId": "measured",
                                "message": {"content": "Final reply", "stop_reason": "end_turn"}}) + "\n")

                ticks = iter(range(0, 100, 4))
                with (
                    patch.object(worker, "load_profile", return_value=(profile, "current")),
                    patch.object(worker, "Console", FixtureConsole),
                    patch.object(worker, "ensure_forwarder"),
                    patch.object(worker.cmw, "workspace_transcript", return_value=transcript),
                    patch.object(worker.cmw, "account_verified",
                                 side_effect=lambda _p, env: env["CLAUDE_CODE_EXPERIMENTAL_CODE_MODE"] == "1"),
                    patch.object(worker.cmw, "frame", side_effect=lambda _: frames.pop(0)),
                    patch.object(worker.cmw, "send",
                                 side_effect=lambda _c, kind, **fields: sent.append((kind, fields))),
                    patch.object(worker.subprocess, "run") as run,
                    patch.object(worker.select, "select",
                                 side_effect=lambda *_: ([sys.stdin] if frames else [], [], [])),
                    patch.object(worker, "events_since", side_effect=[
                        ([], 0), ([{"hook_event_name": "Stop"}], 1),
                        ([], 1), ([{"hook_event_name": "Stop"}], 2),
                    ]),
                    patch.object(worker.time, "monotonic", side_effect=lambda: next(ticks)),
                ):
                    run.return_value.stdout = "active"
                    worker.main(root / "profile.json")
                    first_receipts = sent[:]
                    if accepted:
                        next_coordinates = dict(coordinates, inputId=str(uuid4()), sessionId=str(uuid4()))
                        # The next start fresh-ID differs; the accepted native resume must win.
                        frames.extend([
                            dict(frames_start, **next_coordinates) | {"text": "Next original"},
                            dict(next_coordinates, type="submission_decision", committed=True,
                                 steering=True, observeAcceptance=True),
                        ])
                        sent.clear()
                        worker.main(root / "profile.json")
                        self.assertEqual(sent[0][0], "prepare_submission")
                        self.assertEqual(sent[0][1]["nativeSessionId"], native)
                        self.assertEqual(sent[-1][1]["outcome"]["sessionId"], native)
                        self.assertEqual(sent[-1][1]["outcome"]["steerSubmitted"], [])
                sent = first_receipts
                self.assertEqual(sent[-1], ("outcome", {"outcome": {
                    "phase": "completed", "sessionId": native, "text": "Final reply",
                    "steerSubmitted": [correction]}}))
                self.assertEqual(("steer_accepted", {"ids": [correction]}) in sent, accepted)
                self.assertEqual(("steer_result", {"ids": [correction], "text": None}) in sent,
                                 accepted)


if __name__ == "__main__":
    unittest.main()
