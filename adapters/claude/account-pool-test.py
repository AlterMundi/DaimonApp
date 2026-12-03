#!/usr/bin/env python3
import importlib.util
from pathlib import Path
import tempfile
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from uuid import uuid4

spec = importlib.util.spec_from_file_location("claude_account_pool", Path(__file__).with_name("account-pool.py"))
pooler = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pooler)


class AccountPoolTest(unittest.TestCase):
    def test_two_workers_share_rotation_and_preserve_exact_native_pins(self):
        with tempfile.TemporaryDirectory() as directory:
            pool = {"stateDirectory": directory, "binary": "/claude",
                    "accounts": [{"email": f"{i}@example.invalid", "configurationDirectory": f"/cfg/{i}"}
                                 for i in range(3)]}
            original = {"email": "0@example.invalid", "configurationDirectory": None, "binary": "/legacy"}
            def authenticate(_, account, *_args):
                return account["email"] != "1@example.invalid"
            def select(native, resumed=False):
                return pooler.select_account(pool, home=directory, workspace=directory, native=native,
                    resumed=resumed, original=original, authenticate=authenticate)
            left, right = str(uuid4()), str(uuid4())
            with ThreadPoolExecutor(2) as threads:
                observed = list(threads.map(select, [left, right]))
            self.assertEqual({r["email"] for r in observed}, {"0@example.invalid", "2@example.invalid"})
            self.assertEqual(select(left, resumed=True), observed[0])
            reset = int(time.time()) + 600
            pooler.record_limit(pool, left, reset)
            self.assertEqual(select(left, resumed=True), {
                "reason": "claude_pinned_subscription_unavailable", "resetsAt": reset,
            })
            self.assertEqual(select(str(uuid4()))["email"], observed[1]["email"])
            pooler.record_limit(pool, right, reset - 120)
            self.assertEqual(select(str(uuid4())), {
                "reason": "claude_subscription_pool_unavailable", "resetsAt": reset - 120,
            })

    def test_owner_move_needs_exact_previous_scope_and_private_native_transcript(self):
        with tempfile.TemporaryDirectory() as directory:
            profile = Path(directory) / "second"
            profile.mkdir(mode=0o700)
            first = {"email": "first@example.invalid", "configurationDirectory": None}
            second = {"email": "second@example.invalid", "configurationDirectory": str(profile)}
            native = str(uuid4())
            scope = "a" * 64
            pool = {"stateDirectory": directory, "binary": "/claude", "accounts": [first, second],
                    "continuations": {native: {"email": second["email"], "previousScope": scope}}}
            def resume(previous):
                return pooler.select_account(pool, home=directory, workspace="/workspace", native=native,
                    scope=previous, resumed=True, original={**first, "binary": "/legacy"},
                    authenticate=lambda *_: True)
            self.assertEqual(resume("b" * 64)["email"], first["email"])
            self.assertEqual(resume(scope)["reason"], "claude_continuation_history_unverified")
            transcript = profile / "projects/-workspace" / f"{native}.jsonl"
            transcript.parent.mkdir(parents=True)
            transcript.write_text("fixture history")
            transcript.chmod(0o600)
            self.assertEqual(resume(scope)["previousScope"], scope)
            self.assertEqual(resume("c" * 64)["email"], second["email"])

    def test_draining_prevents_new_sessions_but_does_not_move_a_live_pin(self):
        with tempfile.TemporaryDirectory() as directory:
            account = {"email": "a@example.invalid", "configurationDirectory": "/cfg/a",
                       "drainingAt": 200, "expiresAt": 300}
            pool = {"stateDirectory": directory, "binary": "/claude", "accounts": [account]}
            original = {**account, "binary": "/legacy"}
            native = str(uuid4())
            def select(id, now, resumed=False):
                return pooler.select_account(pool, home=directory, workspace=directory, native=id,
                    resumed=resumed, original=original, authenticate=lambda *_: True, now=now)
            self.assertEqual(select(native, 199)["email"], account["email"])
            self.assertIn("reason", select(str(uuid4()), 200))
            self.assertEqual(select(native, 201, True)["email"], account["email"])
            self.assertEqual(select(native, 300, True)["reason"], "claude_pinned_subscription_unavailable")


if __name__ == "__main__":
    unittest.main()
