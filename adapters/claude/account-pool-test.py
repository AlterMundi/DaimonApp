#!/usr/bin/env python3
import importlib.util
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
from concurrent.futures import ThreadPoolExecutor
from uuid import uuid4

spec = importlib.util.spec_from_file_location("claude_account_pool", Path(__file__).with_name("account-pool.py"))
pooler = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pooler)
STATUSLINE = Path(__file__).with_name("console-statusline.py")


class AccountPoolTest(unittest.TestCase):
    def test_read_only_probe_does_not_create_or_update_the_pool(self):
        with tempfile.TemporaryDirectory() as directory:
            pool = {"stateDirectory": directory}
            native = str(uuid4())
            with self.assertRaises(FileNotFoundError):
                pooler.database(pool, read_only=True)
            self.assertFalse((Path(directory) / "rotation.sqlite3").exists())
            with pooler.closing(pooler.database(pool)) as db:
                db.execute("INSERT INTO pins VALUES(?,?,?,?)",
                           (native, "fixture@example.invalid", "/fixture", "/claude"))
            with pooler.closing(pooler.database(pool, read_only=True)) as db:
                self.assertEqual(db.execute("SELECT config FROM pins WHERE native=?", (native,)).fetchone(),
                                 ("/fixture",))
                with self.assertRaises(sqlite3.OperationalError):
                    db.execute("DELETE FROM pins")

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


def private_write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    fd = os.open(path, os.O_CREAT | os.O_WRONLY | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "wb") as file:
        file.write(data)
    os.chmod(path, 0o600)


class FakeSlots:
    """Fake slot directories on one host; no CLI and no real login."""

    def __init__(self, root, count=3, failover=True):
        self.root = Path(root)
        self.state = self.root / "state"
        self.state.mkdir(mode=0o700)
        self.home = str(self.root / "home")
        self.workspace = str(self.root / "workspace")
        self.logged_out = set()
        accounts = []
        for i in range(count):
            config = self.root / f"ai00{i + 1}" / "config"
            config.mkdir(parents=True, mode=0o700)
            os.chmod(config.parent, 0o700)
            accounts.append({"slot": f"ai00{i + 1}", "email": f"{i}@example.invalid",
                             "configurationDirectory": str(config)})
            self.login(config, time.time() + 30 * 86400)
        self.pool = {"stateDirectory": str(self.state), "binary": "/claude", "accounts": accounts,
                     "failover": failover}

    @staticmethod
    def login(config, ends):
        """A slot's login as Claude Code stores it: only the dates matter here (milliseconds)."""
        path = Path(config) / ".credentials.json"
        path.unlink(missing_ok=True)
        private_write(path, json.dumps({"claudeAiOauth": {
            "accessToken": "fixture", "refreshToken": "fixture", "expiresAt": int((time.time() + 8 * 3600) * 1000),
            "refreshTokenExpiresAt": int(ends * 1000)}}).encode())

    def authenticate(self, _binary, account, *_args):
        return account["email"] not in self.logged_out

    def select(self, native, resumed=False, **extra):
        return pooler.select_account(self.pool, home=self.home, workspace=self.workspace, native=native,
                                     resumed=resumed, original={"email": "0@example.invalid",
                                     "configurationDirectory": None, "binary": "/legacy"},
                                     authenticate=self.authenticate, **extra)

    def transcript(self, slot_index, native):
        root = self.pool["accounts"][slot_index]["configurationDirectory"]
        return pooler.transcript_paths(root, self.workspace, native)


class BrokerTest(unittest.TestCase):

    def test_a_fast_burning_slot_with_many_subagents_moves_before_it_is_exhausted(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            slots.pool["proactiveMoves"] = True
            native = str(uuid4())
            first = slots.select(native)
            private_write(slots.transcript(0, native)[1], b'{"turn":1}\n')
            now = int(time.time())
            reset = now + 3 * 3600
            def observe(utilization, at):
                pooler.record_usage(slots.pool, native, [{"window": "five_hour", "status": "allowed",
                                                          "utilization": utilization, "resetsAt": reset}], now=at)
            # One observation at 79% leaves 21% headroom: above the fixed floor, no early move.
            observe(.79, now)
            def offered(agents=0, at=now):
                result = slots.select(native, resumed=True, scope="a" * 64, now=at, activeAgents=agents)
                return result.get("handoff", {}).get("reason")
            self.assertIsNone(offered())
            # The slot burned 30 points in ten minutes: at that rate it is
            # exhausted long before the next turn boundary.
            observe(.50, now - 600)
            observe(.65, now - 300)
            observe(.80, now)
            with pooler.closing(pooler.database(slots.pool)) as db:
                self.assertEqual(round(pooler.proactive_threshold(db, first["email"], now)), 60)
            # Never while subagents of the session work: the move would restart the console.
            self.assertIsNone(offered(agents=1))
            self.assertEqual(offered(), "headroom")
            # Off unless the owner enables early moves.
            slots.pool["proactiveMoves"] = False
            self.assertIsNone(offered())
            slots.pool["proactiveMoves"] = True
            # Load spreading: a new session avoids the slot that is burning fastest.
            other = slots.select(str(uuid4()), now=now)
            self.assertNotEqual(other["slot"], first["slot"])
            # The early move commits once; the session does not move early again at once.
            target = slots.select(native, resumed=True, scope="a" * 64, now=now)["handoff"]["to"]
            moved = pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                                    origin=first["email"], target=target["email"], reason="headroom",
                                    authenticate=slots.authenticate, now=now)
            self.assertTrue(moved["handedOff"])
            pooler.record_usage(slots.pool, native, [{"window": "five_hour", "status": "allowed",
                                                      "utilization": .95, "resetsAt": reset}], now=now + 60)
            self.assertIsNone(offered(at=now + 120))
            self.assertEqual(offered(at=now + pooler.PROACTIVE_INTERVAL_SECONDS + 60), "headroom")


    def test_early_moves_are_off_by_default_and_refused_at_commit_with_working_subagents(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            native = str(uuid4())
            first = slots.select(native)
            private_write(slots.transcript(0, native)[1], b'{"turn":1}\n')
            now = int(time.time())
            pooler.record_usage(slots.pool, native, [{"window": "five_hour", "status": "allowed",
                                                      "utilization": .99, "resetsAt": now + 3600}], now=now)
            self.assertNotIn("handoff", slots.select(native, resumed=True, scope="a" * 64, now=now))
            target = slots.pool["accounts"][1]["email"]
            def commit(agents):
                return pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                                       origin=first["email"], target=target, reason="headroom",
                                       authenticate=slots.authenticate, now=now, activeAgents=agents)
            self.assertEqual(commit(0), {"reason": "claude_pool_headroom_changed"})
            slots.pool["proactiveMoves"] = True
            self.assertEqual(commit(2), {"reason": "claude_pool_headroom_changed"})
            self.assertTrue(commit(0)["handedOff"])

    def test_arbiter_sessions_keep_off_slots_other_sessions_use(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            caller = slots.select(str(uuid4()))
            arbiter = str(uuid4())
            fresh = slots.select(arbiter, separate=True)
            self.assertNotEqual(fresh["slot"], caller["slot"])
            private_write(slots.transcript([a["slot"] for a in slots.pool["accounts"]].index(fresh["slot"]),
                                           arbiter)[1], b'{"turn":1}\n')
            # A caller later lands on the arbiter's slot: the resumed SDK arbiter is offered a free one.
            intruder = str(uuid4())
            with pooler.Transaction(slots.pool) as db:
                pooler.touch(db, intruder, fresh["email"], int(time.time()))
            offered = slots.select(arbiter, resumed=True, scope="a" * 64, separate=True, sdk=True)
            self.assertEqual(offered["reason"], "claude_pool_separate_handoff")
            self.assertNotIn(offered["handoff"]["to"]["slot"], {caller["slot"], fresh["slot"]})
            # Without the arbiter flag nothing moves.
            self.assertNotIn("handoff", slots.select(arbiter, resumed=True, scope="a" * 64, sdk=True))

    def test_limit_hits_and_waste_are_counted_from_records_only(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            native = str(uuid4())
            slots.select(native)
            now = int(time.time())
            day = time.strftime("%Y-%m-%d", time.gmtime(now))
            reset = now + 3600
            for _ in range(3):  # several sources report the same limit: one hit
                pooler.record_usage(slots.pool, native, [{"window": "five_hour", "status": "rejected",
                                                          "utilization": 1.0, "resetsAt": reset}], now=now)
            stamp = time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(now))
            rows = [
                {"type": "assistant", "uuid": "a1", "timestamp": stamp,
                 "message": {"usage": {"input_tokens": 10, "output_tokens": 90, "cache_read_input_tokens": 900}}},
                {"type": "assistant", "uuid": "a2", "timestamp": stamp, "error": "rate_limit",
                 "message": {"content": "PRIVATE-TEXT"}},
                {"type": "assistant", "uuid": "a3", "timestamp": stamp,
                 "message": {"usage": {"input_tokens": 4, "output_tokens": 6, "cache_creation_input_tokens": 300}}},
            ]
            private_write(slots.transcript(0, native)[1], "\n".join(json.dumps(r) for r in rows).encode())
            result = pooler.limit_waste(slots.pool, day, threshold=0.2)
            self.assertEqual(result["hits"], 1)
            self.assertEqual(result["transcriptRefusals"], 1)
            self.assertEqual(result["wastedTokens"], 304)
            self.assertEqual(result["totalTokens"], 1310)
            self.assertTrue(result["overThreshold"])
            self.assertNotIn("PRIVATE-TEXT", json.dumps(result))
            self.assertNotIn("@", json.dumps(result))

    def test_refresh_idle_runs_claude_only_inside_the_cli_refresh_window(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            now = time.time()
            names = [a["slot"] for a in slots.pool["accounts"]]
            def login(index, seconds):
                path = Path(slots.pool["accounts"][index]["configurationDirectory"]) / ".credentials.json"
                private_write(path, json.dumps({"claudeAiOauth": {"accessToken": "never-read",
                                                                  "expiresAt": int((now + seconds) * 1000)}}).encode())
            (Path(slots.pool["accounts"][2]["configurationDirectory"]) / ".credentials.json").unlink()
            login(0, 3 * 3600)   # hours away: the CLI would answer "not needed"
            login(1, 120)        # inside the CLI's five-minute window
            calls = []
            def run(argv, env, **kwargs):
                calls.append(argv)
                # Model of the installed CLI: it refreshes only within five minutes of expiry.
                directory = env["CLAUDE_CONFIG_DIR"]
                index = next(i for i, a in enumerate(slots.pool["accounts"]) if a["configurationDirectory"] == directory)
                left = pooler.token_expiry(directory) - now
                if left <= 300:
                    login(index, 8 * 3600)
            result = pooler.refresh_idle(slots.pool, now=now, run=run, home=directory)
            actions = {s["slot"]: s["action"] for s in result["slots"]}
            self.assertEqual(actions, {names[0]: "not_due", names[1]: "refreshed", names[2]: "no_login"})
            self.assertEqual(len(calls), 1)
            self.assertIn("--strict-mcp-config", calls[0])
            self.assertIn('{"disableAllHooks":true}', calls[0])
            self.assertNotIn("never-read", json.dumps(result))

    def write_pool(self, slots):
        path = Path(slots.root) / "pool.json"
        private_write(path, json.dumps(slots.pool).encode())
        return path

    def test_console_status_line_feeds_its_slot_and_a_high_window_offers_an_early_move(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            slots.pool["proactiveMoves"] = True
            pool_file = self.write_pool(slots)
            native = str(uuid4())
            first = slots.select(native)
            now = int(time.time())
            event = {"session_id": native, "model": {"id": "fixture-model"}, "rate_limits": {
                "five_hour": {"used_percentage": 90, "resets_at": now + 3600},
                "seven_day": {"used_percentage": 40, "resets_at": now + 3 * 86400}}}
            def status_line(config):
                env = {"PATH": "/usr/bin:/bin", "CLAUDE_CONFIG_DIR": config}
                subprocess.run([sys.executable, "-B", str(STATUSLINE), str(Path(directory) / "statusline.json"),
                                str(pool_file)], input=json.dumps(event), text=True, env=env, check=True,
                               capture_output=True)
            # A console outside the pool records nothing for any slot.
            status_line(str(Path(directory) / "elsewhere"))
            self.assertNotIn("claude_pool_headroom_handoff", json.dumps(slots.select(native, resumed=True)))
            status_line(first["configurationDirectory"])
            windows = pooler.report(slots.pool)["slots"][0]["windows"]
            self.assertEqual(windows["five_hour"]["utilization"], .9)
            self.assertEqual(windows["five_hour"]["status"], "allowed_warning")
            self.assertEqual(windows["seven_day"]["status"], "allowed")
            offered = slots.select(native, resumed=True, scope="a" * 64)
            self.assertEqual(offered["reason"], "claude_pool_headroom_handoff")
            self.assertEqual(offered["handoff"]["reason"], "headroom")
            self.assertEqual(offered["handoff"]["from"]["slot"], first["slot"])

    def test_out_of_turn_typed_refusal_in_the_console_transcript_limits_its_slot(self):
        spec = importlib.util.spec_from_file_location("forwarder", Path(__file__).with_name("console-forwarder.py"))
        forwarder = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(forwarder)
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            pool_file = self.write_pool(slots)
            native = str(uuid4())
            first = slots.select(native)
            _, transcript, _ = slots.transcript(0, native)
            reset = int(time.time()) + 4 * 86400
            refusal = {"type": "assistant", "error": "rate_limit", "sessionId": native, "isSidechain": False,
                       "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "limit"}]},
                       "apiErrorParams": {"rate_limit_info": {"status": "rejected", "resetsAt": reset,
                                                              "rateLimitType": "seven_day"}}}
            untyped = dict(refusal, apiErrorParams={})
            self.assertEqual(forwarder.record_limits(str(pool_file), transcript, [untyped]), 0)
            self.assertNotIn("reason", slots.select(native, resumed=True))
            self.assertEqual(forwarder.record_limits(str(pool_file), transcript, [{"type": "user"}, refusal]), 1)
            self.assertEqual(slots.select(native, resumed=True)["resetsAt"], reset)
            slot = pooler.report(slots.pool)["slots"][0]
            self.assertEqual((slot["state"], slot["limitedUntil"]), ("limited", reset))
            self.assertEqual(slot["windows"]["seven_day"]["status"], "rejected")
            self.assertNotEqual(slots.select(str(uuid4()))["slot"], first["slot"])

    WEEK = pooler.PAID_USE_SECONDS

    def test_one_reading_says_three_facts_and_until_when(self):
        """The plan refused, paid use is permitted, paid use was consumed: kept apart in every form."""
        at, later = 1_800_000_000, 1_800_000_600
        five = {"rateLimitType": "five_hour", "resetsAt": later}
        def headers(http=200, /, **said):
            return {"status": http, "headers": [["Anthropic-Ratelimit-Unified-" + k.replace("_", "-"), v]
                                                  for k, v in said.items()]}
        for reading, facts, plan, paid in (
                ({**five, "status": "allowed"}, "", None, None),
                ({**five, "status": "allowed", "overageStatus": "allowed"}, "permitted", None, None),
                ({**five, "status": "rejected", "overageStatus": "rejected"}, "refused", later, None),
                ({**five, "status": "rejected", "overageStatus": "allowed", "isUsingOverage": True},
                 "refused permitted consumed", later, later),
                ({**five, "status": "allowed", "isUsingOverage": False, "overageInUse": True}, "consumed", None, later),
                ({"rateLimitType": "overage", "status": "allowed", "resetsAt": later}, "consumed", None, at + self.WEEK),
                ({"rateLimitType": "overage", "status": "rejected", "resetsAt": later},
                 "refused consumed", None, at + self.WEEK),
                # A window that is not of WINDOWS dates a refusal, never paid use.
                ({"rateLimitType": "seven_day_overage_included", "status": "rejected", "resetsAt": later},
                 "refused", later, None),
                ({"rateLimitType": "seven_day_overage_included", "status": "allowed", "resetsAt": later,
                  "isUsingOverage": True}, "consumed", None, at + self.WEEK),
                ({"status": "allowed", "resetsAt": later, "isUsingOverage": True}, "consumed", None, at + self.WEEK),
                ({**five, "resetsAt": at - 5, "status": "allowed", "isUsingOverage": True}, "consumed", None, at + self.WEEK),
                (headers(status="allowed", representative_claim="five_hour", reset=str(later), overage_status="allowed",
                         overage_in_use="false"), "permitted", None, None),
                (headers(status="rejected", representative_claim="five_hour", reset=str(later), overage_status="allowed"),
                 "refused permitted consumed", later, later),
                (headers(429, status="rejected", representative_claim="five_hour", reset=str(later),
                         overage_status="allowed"), "refused permitted", later, None),
                (headers(status="allowed", representative_claim="five_hour", reset=str(later), overage_in_use="true"),
                 "consumed", None, later),
                (headers(status="allowed", representative_claim="overage"), "consumed", None, at + self.WEEK),
                # An overload: the plan refused nothing, whatever it says of extra usage.
                ({"status": 429, "headers": [["retry-after", "2"], ["anthropic-ratelimit-unified-overage-status", "rejected"]]},
                 "", None, None),
                ({"status": 429, "headers": [["retry-after", "60"], ["anthropic-ratelimit-unified-status", "rejected"]]},
                 "refused", at + 60, None),
                ({"rateLimitType": [], "status": {}, "resetsAt": "x"}, "", None, None)):
            with self.subTest(reading=reading):
                said = pooler.provider_reading(reading, at)
                self.assertEqual({k for k, v in said["facts"].items() if v}, set(facts.split()))
                self.assertEqual((said["plan"], said["paid"]), (plan, paid))

    def observed(self, slots, index, reading, **when):
        return pooler.observe(slots.pool, pooler.account_id(slots.pool["accounts"][index]["email"]), reading, **when)

    def test_a_slot_on_paid_use_is_out_of_every_selection_and_keeps_its_plan_windows(self):
        now = int(time.time())
        plan = {"rateLimitType": "five_hour", "status": "allowed", "utilization": 0.4, "resetsAt": now + 3600}
        for reading, until in (({"rateLimitType": "overage", "status": "allowed"}, now + self.WEEK),
                               ({**plan, "overageInUse": True}, now + 3600)):
            with self.subTest(reading=reading), tempfile.TemporaryDirectory() as directory:
                slots = FakeSlots(directory, count=2)
                native = str(uuid4())
                first = slots.select(native, now=now)
                private_write(slots.transcript(0, native)[1], b'{"turn":1}\n')
                keys = [f"body:{uuid4()}" for _ in range(2)]
                self.assertIn(first["slot"], [pooler.lease(slots.pool, key=key, now=now)["slot"] for key in keys])
                self.assertIsNone(self.observed(slots, 0, plan, now=now)["until"])
                before = pooler.report(slots.pool, now=now)["slots"][0]
                self.assertEqual(before["state"], "available")
                for _ in range(2):  # told twice, it is one notice
                    self.assertEqual(self.observed(slots, 0, reading, now=now, ident="it")["until"], until)
                # Every route that picks a slot, at its next selection.
                for key in (*keys, f"body:{uuid4()}"):
                    self.assertNotEqual(pooler.lease(slots.pool, key=key, now=now)["slot"], first["slot"])
                for _ in range(3):
                    self.assertNotEqual(pooler.select_call(slots.pool, now=now)["slot"], first["slot"])
                    self.assertNotEqual(slots.select(str(uuid4()), now=now)["slot"], first["slot"])
                held = slots.select(native, resumed=True, now=now)
                self.assertEqual((held["resetsAt"], held["handoff"]["to"]["slot"]), (until, "ai002"))
                after = pooler.report(slots.pool, now=now)
                slot = after["slots"][0]
                self.assertEqual((slot["state"], slot["limitedUntil"], slot["windows"]), ("limited", until, before["windows"]))
                facts = {"refused": False, "permitted": False, "consumed": True}
                [notice] = slot["limitedBy"]
                self.assertEqual({k: notice[k] for k in ("cause", "until", *facts)}, {"cause": "paid", "until": until, **facts})
                [entry] = [e for e in after["recentJournal"] if e["kind"] == "excluded"]
                self.assertEqual({k: entry[k] for k in ("key", "cause", *facts)}, {"key": first["slot"], "cause": "paid", **facts})
                # It ends by itself.
                self.assertIn(first["slot"], {pooler.select_call(slots.pool, now=until + 1)["slot"] for _ in range(2)})

    def test_the_account_that_was_asked_is_out_where_the_directories_were_exchanged(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            asked = pooler.select_call(slots.pool)
            first, second = slots.pool["accounts"]
            first["configurationDirectory"], second["configurationDirectory"] = (
                second["configurationDirectory"], first["configurationDirectory"])
            pooler.observe(slots.pool, pooler.account_id(asked["email"]), {"rateLimitType": "overage", "status": "rejected"})
            states = {s["slot"]: s["state"] for s in pooler.report(slots.pool)["slots"]}
            self.assertEqual(states, {"ai001": "limited", "ai002": "available"})

    def test_a_wrong_notice_is_corrected_alone_with_who_and_why(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            now = int(time.time())
            paid = {"rateLimitType": "overage", "status": "allowed"}
            def notices(at=now, index=0):
                return {n["cause"]: n["notice"] for n in pooler.report(slots.pool, now=at)["slots"][index].get("limitedBy", [])}
            self.observed(slots, 0, {"rateLimitType": "five_hour", "status": "rejected", "resetsAt": now + 600}, now=now)
            self.observed(slots, 0, paid, now=now, ident="read of another account")
            self.observed(slots, 1, paid, now=now)
            both = notices()
            self.assertEqual(set(both), {"plan", "paid"})
            for wrong in ({"notice": both["plan"], "by": "owner", "why": "x"}, {"notice": both["paid"], "by": "", "why": "x"},
                          {"notice": 999, "by": "owner", "why": "x"}):
                with self.assertRaises(ValueError):
                    pooler.correct(slots.pool, wrong.pop("notice"), now=now, **wrong)
            done = pooler.correct(slots.pool, both["paid"], by="owner", why="read of another account", now=now + 1)
            # The plan's refusal stays, and so does the other account's notice.
            self.assertEqual(done, {"notice": both["paid"], "slot": "ai001", "limitedUntil": now + 600})
            self.assertEqual((notices(), notices(index=1).keys()), ({"plan": both["plan"]}, {"paid"}))
            self.assertEqual(pooler.select_call(slots.pool, now=now + 601)["slot"], "ai001")
            entry = json.dumps(pooler.report(slots.pool, now=now + 2)["recentJournal"])
            for said in ("exclusion_corrected", "read of another account", "owner"):
                self.assertIn(said, entry)
            # The same reading told again brings nothing back; a later one does.
            self.observed(slots, 0, paid, at=now, now=now + 5, ident="read of another account")
            self.assertNotIn("paid", notices(now + 5))
            self.observed(slots, 0, paid, at=now, now=now + 5)  # in the second of the first one
            self.assertIn("paid", notices(now + 5))

    def test_a_correction_is_of_the_notice_that_was_seen_and_of_no_other(self):
        def limited(slots, index, now):
            return pooler.report(slots.pool, now=now)["slots"][index].get("limitedUntil")
        def notice(slots, index, now):
            return pooler.report(slots.pool, now=now)["slots"][index]["limitedBy"][-1]["notice"]
        said = {"by": "owner", "why": "wrong"}
        paid = {"rateLimitType": "overage", "status": "allowed"}
        t = int(time.time())
        with self.subTest("a later reading is a notice of its own"), tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            self.observed(slots, 0, {"rateLimitType": "five_hour", "status": "allowed", "isUsingOverage": True,
                                     "resetsAt": t + 360}, now=t)
            first = notice(slots, 0, t)
            self.observed(slots, 0, paid, now=t + 8)
            self.assertEqual(pooler.correct(slots.pool, first, now=t + 10, **said)["limitedUntil"], t + 8 + self.WEEK)
            self.assertEqual({pooler.select_call(slots.pool, now=t + 10)["slot"] for _ in range(2)}, {"ai002"})
            # One in the second of a correction, too.
            second = notice(slots, 0, t + 10)
            self.assertIsNone(pooler.correct(slots.pool, second, now=t + 10, **said)["limitedUntil"])
            self.assertEqual(self.observed(slots, 0, paid, now=t + 10)["until"], t + 10 + self.WEEK)
            self.assertEqual(limited(slots, 0, t + 10), t + 10 + self.WEEK)
            self.assertEqual({pooler.select_call(slots.pool, now=t + 10)["slot"] for _ in range(2)}, {"ai002"})
        with self.subTest("a number is never given again"), tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            before = t - 33 * 86400
            self.observed(slots, 0, {**paid, "overageInUse": True, "rateLimitType": "five_hour", "resetsAt": before + 60},
                          now=before)
            first = notice(slots, 0, before)
            self.observed(slots, 1, paid, now=t)
            with self.assertRaises(ValueError):
                pooler.correct(slots.pool, first, now=t, **said)
            self.assertGreater(notice(slots, 1, t), first)
            self.assertEqual(limited(slots, 1, t), t + self.WEEK)

    def test_the_notices_of_an_account_are_bounded_and_the_last_to_end_stays(self):
        with tempfile.TemporaryDirectory() as directory:
            slots, now = FakeSlots(directory, count=2), int(time.time())
            for n in range(pooler.NOTICES + 20):
                self.observed(slots, 0, {"rateLimitType": "five_hour", "status": "allowed", "overageInUse": True,
                                         "resetsAt": now + 10_000 - n}, now=now)
            slot = pooler.report(slots.pool, now=now)["slots"][0]
            self.assertEqual((len(slot["limitedBy"]), slot["limitedUntil"]), (pooler.NOTICES, now + 10_000))

    def test_a_limit_an_earlier_release_wrote_outlives_a_correction(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            now = int(time.time())
            for order in ("before", "after"):
                with pooler.Transaction(slots.pool) as db:
                    db.execute("DELETE FROM limits")
                    db.execute("DELETE FROM exclusions")
                def earlier(until):
                    with pooler.Transaction(slots.pool) as db:
                        db.execute("""INSERT INTO limits VALUES(?,?) ON CONFLICT(email) DO UPDATE
                                      SET resets=MAX(limits.resets, excluded.resets)""", ("0@example.invalid", until))
                paid = {"rateLimitType": "overage", "status": "allowed"}
                if order == "before":
                    earlier(now + 900)
                self.observed(slots, 0, paid, now=now)
                if order == "after":
                    earlier(now + 9 * 86400)
                [notice] = [n["notice"] for n in pooler.report(slots.pool, now=now)["slots"][0]["limitedBy"] if n["cause"] == "paid"]
                left = pooler.correct(slots.pool, notice, by="owner", why="wrong", now=now)["limitedUntil"]
                self.assertEqual(left, now + 900 if order == "before" else now + 9 * 86400)

    def test_a_refusal_in_a_transcript_counts_from_its_row_in_each_form(self):
        for said, until in (({"rateLimitType": "overage", "resetsAt": 4_000_000_000}, self.WEEK),
                            ({"rateLimitType": "five_hour", "overageInUse": True}, self.WEEK),
                            ({"isUsingOverage": True}, self.WEEK)):
            with self.subTest(said=said), tempfile.TemporaryDirectory() as directory:
                slots = FakeSlots(directory, count=2)
                now = int(time.time())
                at = slots.pool["accounts"][0]["configurationDirectory"]
                def row(age):
                    return {"type": "assistant", "error": "rate_limit", "quotaLimits": {"status": "rejected", **said},
                            "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(now - age))}
                self.assertFalse(pooler.record_transcript_limit(slots.pool, row(8 * 86400), directory=at, now=now))
                self.assertTrue(pooler.record_transcript_limit(slots.pool, row(60), directory=at, now=now))
                self.assertEqual(pooler.report(slots.pool, now=now)["slots"][0]["limitedUntil"], now - 60 + until)
                self.assertEqual({pooler.select_call(slots.pool, now=now)["slot"] for _ in range(2)}, {"ai002"})

    def test_the_core_is_not_handed_back_a_seat_that_went_out_after_the_offer(self):
        """`take` of the core's adapter: an early move is offered, and both seats go out before it commits."""
        text = (Path(__file__).parents[1] / "claude-contract/src/seat.py").read_text().split("\ntry:\n    main()")[0]
        seat = {}
        exec(compile(text, "seat.py", "exec"), seat)
        for busy in (False, True):
            with self.subTest(busy=busy), tempfile.TemporaryDirectory() as directory:
                slots = FakeSlots(directory, count=2)
                slots.pool["proactiveMoves"] = True
                native = str(uuid4())
                first = slots.select(native)
                private_write(slots.transcript(0, native)[1], b'{"turn":1}\n')
                now = int(time.time())
                pooler.record_usage(slots.pool, native, [{"window": "five_hour", "status": "allowed_warning",
                                                          "utilization": 0.91, "resetsAt": now + 3600}])
                real, offers = pooler.select_account, []
                def out_meanwhile(*args, **kwargs):
                    offers.append(real(*args, authenticate=slots.authenticate, **kwargs))
                    with pooler.Transaction(slots.pool) as db:
                        for account in slots.pool["accounts"]:
                            db.execute("INSERT OR REPLACE INTO limits VALUES(?,?)", (account["email"], now + 600))
                    return offers[-1]
                def turns():
                    with pooler.Transaction(slots.pool) as db:
                        return db.execute("SELECT turns FROM activity WHERE native=?", (native,)).fetchone()
                before = turns()
                pooler.select_account = out_meanwhile
                try:
                    taken = seat["take"](pooler, slots.pool, native=native, home=slots.home, workspace=slots.workspace,
                                         started=True, idle=not busy, busy=busy, human=True)
                finally:
                    pooler.select_account = real
                self.assertEqual(offers[0]["handoff"]["reason"], "headroom")
                self.assertEqual((taken.get("slot"), taken.get("cut")), (None, None))
                self.assertEqual((taken["resetsAt"], turns()), (now + 600, before))
                self.assertEqual(first["slot"], "ai001")

    def test_a_committed_move_survives_a_worker_crash_before_gateway_records_the_new_scope(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            native, sdk_native = str(uuid4()), str(uuid4())
            slots.select(native)
            slots.select(sdk_native)
            for session in (native, sdk_native):
                index = next(i for i, a in enumerate(slots.pool["accounts"])
                             if a["email"] == slots.select(session, resumed=True)["email"])
                private_write(slots.transcript(index, session)[1], b'{"turn":1}\n')
            scopes = ("a" * 64, "b" * 64)
            def move(session, **extra):
                pinned = slots.select(session, resumed=True, allowHandoff=False)
                target = next(a for a in slots.pool["accounts"] if a["email"] != pinned["email"])
                return pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=session,
                                       origin=pinned["email"], target=target["email"],
                                       authenticate=slots.authenticate, **extra)
            console = move(native, console_scopes=scopes, writerGone=True)
            sdk = move(sdk_native, sdk_scope="c" * 64)
            # The worker dies here. A later worker reads a copy of the committed state.
            copy = Path(directory) / "restarted"
            copy.mkdir(mode=0o700)
            os.chmod(copy, 0o700)
            source = Path(slots.pool["stateDirectory"]) / "rotation.sqlite3"
            private_write(copy / "rotation.sqlite3", source.read_bytes())
            restarted = dict(slots.pool, stateDirectory=str(copy))
            self.assertTrue(pooler.console_handoff_matches(restarted, native, *scopes,
                                                           {**console, "binary": slots.pool["binary"]}))
            again = pooler.select_account(restarted, home=slots.home, workspace=slots.workspace, native=sdk_native,
                                          resumed=True, scope="c" * 64, sdk=True, authenticate=slots.authenticate,
                                          original={"email": "0@example.invalid", "configurationDirectory": None,
                                                    "binary": "/legacy"})
            self.assertEqual((again["slot"], again["previousScope"]), (sdk["slot"], "c" * 64))

    def test_eligible_slot_moves_before_observed_quota_is_exhausted(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            slots.pool["proactiveMoves"] = True
            native = str(uuid4())
            first = slots.select(native)
            _, source, _ = slots.transcript(0, native)
            private_write(source, b'{"turn":1}\n')
            reset = int(time.time()) + 600
            pooler.record_usage(slots.pool, native, [{
                "window": "five_hour", "status": "allowed_warning", "utilization": .91, "resets_at": reset,
            }])
            scope = "a" * 64
            offered = slots.select(native, resumed=True, scope=scope, sdk=True)["handoff"]
            self.assertEqual(offered["reason"], "headroom")
            self.assertEqual(slots.select(native, resumed=True, allowHandoff=False)["slot"], first["slot"])
            moved = pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                                    origin=first["email"], target=offered["to"]["email"],
                                    reason=offered["reason"], sdk_scope=scope, authenticate=slots.authenticate)
            self.assertEqual(slots.select(native, resumed=True, sdk=True, scope=scope)["previousScope"], scope)
            self.assertNotIn("previousScope", slots.select(native, resumed=True, sdk=True, scope="b" * 64))
            self.assertEqual(moved["slot"], offered["to"]["slot"])

    def test_fresh_sessions_prefer_the_slot_with_most_window_headroom(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            now = int(time.time())
            busy, weekly = str(uuid4()), str(uuid4())
            self.assertEqual(slots.select(busy)["slot"], "ai001")
            self.assertEqual(slots.select(weekly)["slot"], "ai002")
            pooler.record_usage(slots.pool, busy, [
                {"window": "five_hour", "status": "allowed_warning", "utilization": 0.9, "resetsAt": now + 3600}])
            pooler.record_usage(slots.pool, weekly, [
                {"window": "seven_day", "status": "allowed", "utilization": 0.7, "resetsAt": now + 86400}])
            # ai003 is unobserved and so fully free; then ai002 (30%) before ai001 (10%).
            picks = [slots.select(str(uuid4()))["slot"] for _ in range(3)]
            self.assertEqual(picks[0], "ai003")
            self.assertNotIn("ai001", picks[1:2])
            # An observation whose window has reset no longer counts.
            pooler.record_usage(slots.pool, busy, [
                {"window": "five_hour", "status": "allowed", "utilization": 0.95, "resetsAt": now - 1}])
            report = pooler.report(slots.pool)
            first = next(s for s in report["slots"] if s["slot"] == "ai001")
            self.assertEqual(first["headroom"], 1.0)

    def test_a_rejected_window_excludes_its_slot_until_reset(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            native = str(uuid4())
            self.assertEqual(slots.select(native)["slot"], "ai001")
            reset = int(time.time()) + 600
            pooler.record_usage(slots.pool, native, [
                {"window": "five_hour", "status": "rejected", "utilization": 1.0, "resetsAt": reset}])
            self.assertEqual([slots.select(str(uuid4()))["slot"] for _ in range(2)], ["ai002", "ai002"])
            report = pooler.report(slots.pool)
            self.assertEqual(report["slots"][0]["state"], "limited")
            self.assertEqual(report["slots"][0]["limitedUntil"], reset)
            self.assertNotIn("example.invalid", json.dumps(report))

    def test_failover_is_offered_only_when_enabled_and_never_committed_by_select(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2, failover=False)
            native = str(uuid4())
            slots.select(native)
            pooler.record_limit(slots.pool, native, int(time.time()) + 600)
            self.assertNotIn("handoff", slots.select(native, resumed=True))
            slots.pool["failover"] = True
            offered = slots.select(native, resumed=True)
            self.assertEqual(offered["reason"], "claude_pinned_subscription_unavailable")
            self.assertEqual((offered["handoff"]["from"]["slot"], offered["handoff"]["to"]["slot"]),
                             ("ai001", "ai002"))
            self.assertEqual(slots.select(native, resumed=True, allowHandoff=False).get("handoff"), None)
            # Nothing moved: the session is still pinned to the limited slot.
            self.assertEqual(slots.select(native, resumed=True)["handoff"]["from"]["slot"], "ai001")

    def test_capacity_reads_the_pinned_slot_and_offers_failover_without_committing(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2, failover=False)
            native = str(uuid4())
            # The profile account is slot ai001; this session is pinned to ai002.
            slots.select(str(uuid4()))
            self.assertEqual(slots.select(native)["slot"], "ai002")

            def capacity():
                return pooler.capacity_status(slots.pool, native=native, home=slots.home,
                                              workspace=slots.workspace, authenticate=slots.authenticate,
                                              original={"email": "0@example.invalid",
                                                        "configurationDirectory": None, "binary": "/legacy"})
            status = capacity()
            self.assertEqual(status["pinned"]["slot"], "ai002")
            self.assertEqual(status["pinned"]["email"], "1@example.invalid")
            self.assertNotIn("failover", status)
            pooler.record_limit(slots.pool, native, int(time.time()) + 600)
            self.assertNotIn("failover", capacity(), "failover stays off unless enabled")
            slots.pool["failover"] = True
            offered = capacity()
            self.assertEqual(offered["pinned"]["slot"], "ai002")
            self.assertEqual(offered["failover"]["slot"], "ai001")
            # Nothing moved: the session is still pinned to the limited slot.
            self.assertEqual(slots.select(native, resumed=True)["handoff"]["from"]["slot"], "ai002")
            slots.logged_out.add("0@example.invalid")
            self.assertNotIn("failover", capacity(), "an unauthenticated target is never offered")
            slots.logged_out.clear()
            # A legacy session without a pin reads the original profile account.
            legacy = pooler.capacity_status(slots.pool, native=str(uuid4()), home=slots.home,
                                            workspace=slots.workspace, authenticate=slots.authenticate,
                                            original={"email": "0@example.invalid",
                                                      "configurationDirectory": None, "binary": "/legacy"})
            self.assertEqual(legacy["pinned"]["slot"], "ai001")

    def test_handoff_exports_the_native_history_and_moves_the_pin_once(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            native = str(uuid4())
            slots.select(native)
            _, source, source_dir = slots.transcript(0, native)
            private_write(source, b'{"turn":1}\n{"turn":2}\n')
            private_write(source_dir / "subagents" / "agent-a.jsonl", b'{"agent":1}\n')
            pooler.record_limit(slots.pool, native, int(time.time()) + 600)
            offer = slots.select(native, resumed=True)["handoff"]
            moved = pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                                    origin=offer["from"]["email"], target=offer["to"]["email"],
                                    authenticate=slots.authenticate)
            self.assertEqual((moved["slot"], moved["handedOff"]), ("ai002", True))
            _, target, target_dir = slots.transcript(1, native)
            self.assertEqual(target.read_bytes(), source.read_bytes())
            self.assertEqual((target_dir / "subagents" / "agent-a.jsonl").read_bytes(), b'{"agent":1}\n')
            self.assertEqual(target.stat().st_mode & 0o777, 0o600)
            self.assertTrue(source.exists(), "the origin history stays intact")
            resumed = slots.select(native, resumed=True)
            self.assertEqual(resumed["slot"], "ai002")
            self.assertNotIn("handoff", resumed)
            # A repeated commit of the same offer finds the pin already moved.
            again = pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                                    origin=offer["from"]["email"], target=offer["to"]["email"],
                                    authenticate=slots.authenticate)
            self.assertEqual(again, {"reason": "claude_pinned_subscription_unavailable"})
            report = pooler.report(slots.pool)
            self.assertEqual(report["recentTransitions"][0]["origin"], "ai001")
            self.assertEqual(report["recentTransitions"][0]["target"], "ai002")

    def test_handoff_back_replaces_only_an_earlier_prefix_and_refuses_divergence(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            native = str(uuid4())
            slots.select(native)
            _, first, _ = slots.transcript(0, native)
            _, second, _ = slots.transcript(1, native)
            private_write(first, b"a\n")
            emails = [a["email"] for a in slots.pool["accounts"]]
            def move(origin, target):
                return pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                                       origin=origin, target=target, authenticate=slots.authenticate)
            self.assertEqual(move(emails[0], emails[1])["slot"], "ai002")
            private_write(second, b"a\nb\n")  # The session continued on the second slot.
            self.assertEqual(move(emails[1], emails[0])["slot"], "ai001")
            self.assertEqual(first.read_bytes(), b"a\nb\n")
            private_write(second, b"x\n")  # Diverged and just written: a writer may be on it.
            self.assertEqual(move(emails[0], emails[1]), {"reason": "claude_continuation_history_unverified"})
            self.assertEqual(slots.select(native, resumed=True)["slot"], "ai001")

    def test_a_stale_diverged_copy_on_an_unpinned_target_is_set_aside_and_the_move_commits(self):
        """A process cut mid-line left a copy on the target hours ago (incident
        2026-12-20, transfers 76-80): it is kept under a suffix, never deleted,
        and the current history moves there."""
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            native = str(uuid4())
            slots.select(native)
            _, first, _ = slots.transcript(0, native)
            _, second, second_dir = slots.transcript(1, native)
            private_write(first, b'{"turn":1}\n{"turn":2}\n{"turn":3}\n')
            private_write(second, b'{"tXrn":1}\n{"tu')
            private_write(second_dir / "subagents" / "agent-a.jsonl", b"old\n")
            hours_ago = time.time() - 3 * 3600
            os.utime(second, (hours_ago, hours_ago))
            emails = [a["email"] for a in slots.pool["accounts"]]
            moved = pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                                    origin=emails[0], target=emails[1], authenticate=slots.authenticate)
            self.assertEqual((moved["slot"], moved["handedOff"]), ("ai002", True))
            self.assertEqual(second.read_bytes(), first.read_bytes())
            aside, = second.parent.glob(f"{native}.jsonl.diverged-*")
            self.assertEqual(aside.read_bytes(), b'{"tXrn":1}\n{"tu')
            kept, = second.parent.glob(f"{native}.diverged-*")
            self.assertEqual((kept / "subagents" / "agent-a.jsonl").read_bytes(), b"old\n")
            self.assertEqual(slots.select(native, resumed=True)["slot"], "ai002")

    def test_a_diverged_copy_that_may_have_a_writer_is_still_refused(self):
        """Pinned there, held open, or written within the quiet time: refused,
        and the copy is untouched."""
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            native = str(uuid4())
            slots.select(native)
            _, first, _ = slots.transcript(0, native)
            _, second, _ = slots.transcript(1, native)
            private_write(first, b"a\nb\n")
            private_write(second, b"x\n")
            hours_ago = time.time() - 3 * 3600
            os.utime(second, (hours_ago, hours_ago))
            roots = [Path(a["configurationDirectory"]) for a in slots.pool["accounts"]]
            # Not proven unpinned (the console's own path, a body adoption).
            with self.assertRaises(pooler.HistoryConflict):
                pooler.export_session(roots[0], roots[1], slots.workspace, native)
            # A process holds it open.
            with open(second, "rb"):
                with self.assertRaises(pooler.HistoryConflict):
                    pooler.export_session(roots[0], roots[1], slots.workspace, native, unpinned_target=True)
            # The session is pinned to the target: hand_off refuses before any copy.
            emails = [a["email"] for a in slots.pool["accounts"]]
            self.assertEqual(pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                                             origin=emails[1], target=emails[0], authenticate=slots.authenticate),
                             {"reason": "claude_pinned_subscription_unavailable"})
            self.assertEqual(second.read_bytes(), b"x\n")
            self.assertEqual(list(second.parent.glob("*.diverged-*")), [])

    def moved_twice(self, directory):
        """A session that went from slot 1 to 2 to 3, two days ago: (slots, native, move, its three transcripts)."""
        slots = FakeSlots(directory)
        native = str(uuid4())
        slots.select(native)
        emails = [a["email"] for a in slots.pool["accounts"]]

        def move(origin, target):
            return pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                                   origin=emails[origin], target=emails[target], authenticate=slots.authenticate)
        paths = [slots.transcript(i, native)[1] for i in range(3)]
        text = b"".join(b'{"turn":%d}\n' % n for n in range(4))
        for i, path in enumerate(paths):
            private_write(path, text[:11 * (i + 1)])
            private_write(path.with_suffix("") / "subagents" / "agent-a.jsonl", b'{"agent":1}\n')
            if i < 2:
                self.assertEqual(move(i, i + 1)["slot"], f"ai00{i + 2}")
        self.aged(directory)
        return slots, native, move, paths

    @staticmethod
    def aged(directory):
        past = time.time() - 2 * 86400
        for path in Path(directory).glob("ai*/config/projects/**/*"):
            if path.is_file():
                os.utime(path, (past, past))

    def test_copies_that_moves_left_are_removed_and_the_pinned_and_the_longest_stay(self):
        with tempfile.TemporaryDirectory() as directory:
            slots, native, _, (first, second, third) = self.moved_twice(directory)
            side = [p.with_suffix("") / "subagents" / "agent-a.jsonl" for p in (first, second, third)]
            others = [second.with_name(f"{native}.jsonl.diverged-20261220T000000Z"),
                      second.with_name(f"{native}.diverged-20261220T000000Z") / "agent-a.jsonl",
                      second.parent / "memory" / "MEMORY.md", second.with_name(f"{uuid4()}.jsonl")]
            for path in others:
                private_write(path, b"{")
                private_write(slots.transcript(2, native)[0] / path.relative_to(second.parent), b"{}")
            self.aged(directory)
            dry = pooler.remove_copies(slots.pool, home=slots.home, dry_run=True)
            self.assertEqual((dry["files"], dry["bytes"], dry["left"]), (4, 11 + 22 + 2 * 12, {}))
            self.assertTrue(all(p.exists() for p in (first, second, *side)))
            self.assertEqual(pooler.remove_copies(slots.pool, home=slots.home), {**dry, "dryRun": False})
            self.assertEqual([p.exists() for p in (first, second, third, *side)], [False, False, True] * 2)
            self.assertTrue(all(p.exists() for p in others))
            with pooler.closing(pooler.database(slots.pool)) as db:
                entry, = [e for e in pooler.journal_entries(db) if e["kind"] == "copies_removed"]
            self.assertEqual(entry["key"], native)
            self.assertEqual(slots.select(native, resumed=True)["slot"], "ai003")
            self.assertEqual(pooler.remove_copies(slots.pool, home=slots.home)["files"], 0)

    def test_a_subagent_s_history_that_only_one_slot_has_outlives_a_move_back_to_it(self):
        """With its transcript there and with that one removed as a copy, whichever way it differs."""
        for removed in (True, False):
            for only in (b'{"agent":"only here"}\n', b'{"agent":1}\n{"only":"here"}\n'):
                with self.subTest(removed=removed, only=only), tempfile.TemporaryDirectory() as directory:
                    slots, native, move, (_, second, third) = self.moved_twice(directory)
                    side = second.with_suffix("") / "subagents" / "agent-a.jsonl"
                    private_write(side, only)
                    self.aged(directory)
                    if removed:
                        pooler.remove_copies(slots.pool, home=slots.home)
                    self.assertEqual((second.exists(), side.read_bytes()), (not removed, only))
                    self.assertEqual(move(2, 1)["slot"], "ai002")
                    self.assertEqual((second.read_bytes(), side.read_bytes()), (third.read_bytes(), b'{"agent":1}\n'))
                    aside, = second.parent.glob("**/*.diverged-*")
                    self.assertEqual(aside.read_bytes(), only)
                    self.aged(directory)
                    # What has nothing of its own is replaced, and leaves nothing.
                    self.assertEqual((move(1, 2)["slot"], move(2, 1)["slot"]), ("ai003", "ai002"))
                    self.assertEqual(list(second.parent.glob("**/*.diverged-*")), [aside])

    def test_the_pinned_copy_stays_when_another_slot_has_a_longer_one(self):
        with tempfile.TemporaryDirectory() as directory:
            slots, _, _, (first, second, third) = self.moved_twice(directory)
            private_write(first, second.read_bytes() + b'{"turn":2}\n{"turn":3}\n')
            self.aged(directory)
            pooler.remove_copies(slots.pool, home=slots.home)
            self.assertEqual([p.exists() for p in (first, second, third)], [True, False, True])

    def test_a_copy_that_differs_is_recent_or_open_or_a_link_stays(self):
        with tempfile.TemporaryDirectory() as directory:
            slots, _, _, (first, second, _) = self.moved_twice(directory)
            private_write(first, b'{"turn":9}\n')
            self.aged(directory)
            with open(second, "rb"):
                left = pooler.remove_copies(slots.pool, home=slots.home)["left"]
            self.assertEqual((left, first.exists(), second.exists()), ({"differs": 1, "open": 1}, True, True))
            with patch.object(pooler, "open_files", return_value=None):
                self.assertEqual(pooler.remove_copies(slots.pool, home=slots.home)["left"], {"differs": 1, "open": 1})
            os.utime(second)
            self.assertEqual(pooler.remove_copies(slots.pool, home=slots.home)["left"], {"differs": 1, "recent": 1})
        with tempfile.TemporaryDirectory() as directory:
            slots, _, _, (first, second, third) = self.moved_twice(directory)
            # Two slots with one directory: what looks like a copy is the only one.
            projects = second.parents[1]
            projects.rename(projects.with_name("away"))
            projects.symlink_to(third.parents[1])
            pooler.remove_copies(slots.pool, home=slots.home)
            self.assertEqual([p.exists() for p in (first, second, third)], [False, True, True])

    def test_one_file_under_two_names_is_no_copy(self):
        with tempfile.TemporaryDirectory() as directory:
            slots, _, _, (first, second, third) = self.moved_twice(directory)
            first.unlink()
            # As one directory mounted in two slots: no path tells that it is the same.
            projects = second.parents[1]
            projects.rename(projects.with_name("away"))
            projects.symlink_to(third.parents[1])
            with patch.object(Path, "resolve", lambda path, strict=False: path):
                done = pooler.remove_copies(slots.pool, home=slots.home)
            self.assertTrue(third.exists() and (third.with_suffix("") / "subagents" / "agent-a.jsonl").exists())
            self.assertEqual(done["left"], {"same_file": 2})

    def test_a_pin_that_reaches_its_slot_through_a_link_keeps_that_slot_s_copy(self):
        with tempfile.TemporaryDirectory() as directory:
            slots, _, _, (first, second, third) = self.moved_twice(directory)
            Path(slots.home).mkdir()
            (Path(slots.home) / ".claude").symlink_to(third.parents[2])
            with pooler.closing(pooler.database(slots.pool)) as db:
                db.execute("UPDATE pins SET config=NULL")  # as a session from before the pool
            private_write(first, third.read_bytes() + b'{"turn":3}\n')
            self.aged(directory)
            pooler.remove_copies(slots.pool, home=slots.home)
            self.assertEqual([p.exists() for p in (first, second, third)], [True, False, True])

    def test_a_session_with_no_history_in_its_pinned_slot_is_left_whole(self):
        with tempfile.TemporaryDirectory() as directory:
            slots, _, _, (first, second, third) = self.moved_twice(directory)
            third.unlink()
            done = pooler.remove_copies(slots.pool, home=slots.home)
            self.assertEqual((done["files"], done["left"]), (0, {"unpinned": 3}))
            self.assertTrue(first.exists() and second.exists())

    def test_tool_results_stay_where_the_history_names_them(self):
        with tempfile.TemporaryDirectory() as directory:
            slots, _, _, paths = self.moved_twice(directory)
            saved = [p.with_suffix("") / "tool-results" / "b1.txt" for p in paths]
            for path in saved:
                private_write(path, b"the whole output")
            self.aged(directory)
            self.assertEqual(pooler.remove_copies(slots.pool, home=slots.home)["files"], 4)
            self.assertTrue(all(p.exists() for p in saved))

    def test_a_busy_pool_ends_the_run_and_the_next_one_goes_on(self):
        with tempfile.TemporaryDirectory() as directory:
            slots, _, _, (first, second, _) = self.moved_twice(directory)
            enter = pooler.Transaction.__enter__

            def held(transaction):
                transaction.db.execute("PRAGMA busy_timeout=100")
                return enter(transaction)
            with pooler.closing(pooler.database(slots.pool)) as other, \
                    patch.object(pooler.Transaction, "__enter__", held):
                other.execute("BEGIN IMMEDIATE")
                done = pooler.remove_copies(slots.pool, home=slots.home)
                self.assertEqual((done["files"], done["stopped"], first.exists()), (0, "busy", True))
                other.execute("ROLLBACK")
            with patch.object(pooler, "journal", side_effect=sqlite3.OperationalError("database or disk is full")):
                done = pooler.remove_copies(slots.pool, home=slots.home)
            self.assertEqual((done["files"], done["stopped"]), (4, "database or disk is full"))
            self.assertIsNone(pooler.remove_copies(slots.pool, home=slots.home)["stopped"])
            self.assertFalse(second.exists())

    def test_a_copy_that_others_can_read_stays_and_is_counted(self):
        with tempfile.TemporaryDirectory() as directory:
            slots, _, _, (first, second, _) = self.moved_twice(directory)
            second.chmod(0o664)
            done = pooler.remove_copies(slots.pool, home=slots.home)
            self.assertEqual((done["files"], done["left"], second.exists()), (3, {"mode": 1}, True))

    def test_a_move_that_commits_after_the_comparison_keeps_the_copy_it_made(self):
        with tempfile.TemporaryDirectory() as directory:
            slots, native, move, (first, second, third) = self.moved_twice(directory)
            enter, moves = pooler.Transaction.__enter__, []

            def after_a_move(transaction):
                if not moves:
                    moves.append(None)
                    transaction.db.close()
                    moves.append(move(2, 0))
                    transaction.db = pooler.database(slots.pool)
                return enter(transaction)
            with patch.object(pooler.Transaction, "__enter__", after_a_move):
                done = pooler.remove_copies(slots.pool, home=slots.home)
            self.assertEqual((moves[1]["slot"], done["files"], done["left"]), ("ai001", 0, {"moving": 4}))
            self.assertEqual(first.read_bytes(), third.read_bytes())
            self.assertTrue(second.exists())
            self.assertEqual(slots.select(native, resumed=True)["slot"], "ai001")

    def test_a_removal_waits_for_the_move_that_compares_the_same_copy(self):
        with tempfile.TemporaryDirectory() as directory:
            slots, _, move, (first, _, third) = self.moved_twice(directory)
            digest, comparing, go_on = pooler.digest, threading.Event(), threading.Event()
            mover = []

            def slow(path, size=None):
                if threading.current_thread() in mover and not comparing.is_set():
                    comparing.set()
                    go_on.wait(20)
                return digest(path, size)

            def moves():
                mover.append(threading.current_thread())
                return move(2, 0)
            with patch.object(pooler, "digest", slow), ThreadPoolExecutor(2) as threads:
                moved = threads.submit(moves)
                self.assertTrue(comparing.wait(20))
                removal = threads.submit(pooler.remove_copies, slots.pool, home=slots.home)
                time.sleep(1)
                self.assertTrue(first.exists() and not removal.done())
                go_on.set()
                self.assertEqual(moved.result(20)["slot"], "ai001")
                self.assertEqual(removal.result(20)["left"], {"moving": 4})
            self.assertEqual(first.read_bytes(), third.read_bytes())

    def test_a_move_under_way_in_the_journal_keeps_every_copy_until_it_ends(self):
        with tempfile.TemporaryDirectory() as directory:
            slots, native, _, _ = self.moved_twice(directory)
            for step in ("decided", "writer_retired", "committed", "resumed"):
                with pooler.closing(pooler.database(slots.pool)) as db:
                    db.execute("DELETE FROM transfers")
                    db.execute("INSERT INTO transfers(native,origin,target,step,started,updated) VALUES(?,?,?,?,1,1)",
                               (native, "ai003", "ai001", step))
                done = pooler.remove_copies(slots.pool, home=slots.home)
                self.assertEqual(done["files"], 4 if step == "resumed" else 0, step)

    def test_no_copy_goes_when_the_pins_cannot_be_read(self):
        with tempfile.TemporaryDirectory() as directory:
            slots, _, _, paths = self.moved_twice(directory)
            (slots.state / "rotation.sqlite3").write_bytes(b"not a database, and long enough to be read as one" * 40)
            with self.assertRaises(sqlite3.DatabaseError):
                pooler.remove_copies(slots.pool, home=slots.home)
            self.assertTrue(all(p.exists() for p in paths))

    def test_console_scope_survives_consecutive_moves_before_gateway_accepts(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            native = str(uuid4())
            first = slots.select(native)
            _, source, _ = slots.transcript(0, native)
            private_write(source, b'{"turn":1}\n')
            scopes = ("a" * 64, "b" * 64)
            def move(origin, target_index, console_scopes=None):
                return pooler.hand_off(
                    slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                    origin=origin["email"], target=slots.pool["accounts"][target_index]["email"],
                    authenticate=slots.authenticate, console_scopes=console_scopes,
                    writerGone=console_scopes is not None)
            second = move(first, 1, scopes)
            self.assertTrue(pooler.console_handoff_matches(slots.pool, native, *scopes, second))
            third = move(second, 2, scopes)
            self.assertTrue(pooler.console_handoff_matches(slots.pool, native, *scopes, third))
            self.assertFalse(pooler.console_handoff_matches(slots.pool, native, *scopes, second))
            self.assertFalse(pooler.console_handoff_matches(slots.pool, native, scopes[0], "c" * 64, third))
            back = move(third, 1)
            self.assertFalse(pooler.console_handoff_matches(slots.pool, native, *scopes, back))

    def test_handoff_without_history_or_to_an_unauthenticated_slot_keeps_the_pin(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=3)
            native = str(uuid4())
            slots.select(native)
            emails = [a["email"] for a in slots.pool["accounts"]]
            kwargs = dict(home=slots.home, workspace=slots.workspace, native=native, origin=emails[0],
                          authenticate=slots.authenticate)
            self.assertEqual(pooler.hand_off(slots.pool, target=emails[1], **kwargs)["reason"],
                             "claude_continuation_history_unverified")
            _, source, _ = slots.transcript(0, native)
            private_write(source, b"a\n")
            slots.logged_out.add(emails[2])
            self.assertEqual(pooler.hand_off(slots.pool, target=emails[2], **kwargs)["reason"],
                             "claude_pinned_subscription_unavailable")
            self.assertEqual(slots.select(native, resumed=True)["slot"], "ai001")
            # A logged-out slot is never offered either.
            pooler.record_limit(slots.pool, native, int(time.time()) + 600)
            self.assertEqual(slots.select(native, resumed=True)["handoff"]["to"]["slot"], "ai002")

    def test_a_legacy_session_can_fail_over_but_never_into_a_draining_slot(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=3)
            slots.pool["accounts"][1]["drainingAt"] = 1
            native = str(uuid4())
            # Never selected through the pool: the legacy original binding is ai001.
            slots.pool["accounts"][0]["configurationDirectory"] = None
            slots.logged_out.add("0@example.invalid")
            offer = slots.select(native, resumed=True)["handoff"]
            self.assertEqual((offer["from"]["slot"], offer["to"]["slot"]), ("ai001", "ai003"))
            _, source, _ = pooler.transcript_paths(Path(slots.home) / ".claude", slots.workspace, native)
            private_write(source, b"legacy\n")
            moved = pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                                    origin=offer["from"]["email"], target=offer["to"]["email"],
                                    authenticate=slots.authenticate)
            self.assertEqual(moved["slot"], "ai003")
            self.assertEqual(pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                                             origin="2@example.invalid", target="1@example.invalid",
                                             authenticate=slots.authenticate)["reason"],
                             "claude_pinned_subscription_unavailable")

    def test_report_verifies_logins_without_exposing_accounts(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=3)
            def auth(_binary, config, *_):
                index = int(Path(config).parent.name[-1]) - 1
                if index == 2:
                    return {"loggedIn": False, "authMethod": "none", "apiProvider": "firstParty"}
                return {"loggedIn": True, "authMethod": "claude.ai", "apiProvider": "firstParty",
                        "email": f"{index if index == 0 else 9}@example.invalid", "subscriptionType": "max"}
            report = pooler.report(slots.pool, verify=True, authenticate=auth)
            self.assertEqual([s["login"] for s in report["slots"]], ["valid", "other_account", "missing"])
            self.assertEqual([s["state"] for s in report["slots"]], ["available", "login_required", "login_required"])
            self.assertNotIn("example.invalid", json.dumps(report))
            self.assertNotIn(str(slots.root), json.dumps(report))

    def test_prepare_and_enroll_a_new_slot_in_the_private_pool_file(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=1)
            path = Path(directory) / "pool.json"
            private_write(path, json.dumps({k: v for k, v in slots.pool.items()}).encode())
            prepared = pooler.prepare_slot(str(path), "ai007")
            config = prepared["configurationDirectory"]
            self.assertEqual(os.stat(config).st_mode & 0o777, 0o700)
            missing = pooler.enroll(str(path), "ai007", config,
                                    authenticate=lambda *_: {"loggedIn": False})
            self.assertEqual(missing, {"slot": "ai007", "enrolled": False, "reason": "login_missing"})
            login = {"loggedIn": True, "authMethod": "claude.ai", "apiProvider": "firstParty",
                     "email": "7@example.invalid", "subscriptionType": "max"}
            done = pooler.enroll(str(path), "ai007", config, authenticate=lambda *_: login)
            self.assertEqual(done, {"slot": "ai007", "enrolled": True, "plan": "max", "profile": "unconfigured"})
            self.assertNotIn("example.invalid", json.dumps(done))
            pool = pooler.load_pool(str(path))
            self.assertEqual([a["slot"] for a in pool["accounts"]], ["ai001", "ai007"])
            self.assertEqual(os.stat(path).st_mode & 0o777, 0o600)
            self.assertEqual(pooler.enroll(str(path), "ai008", config, authenticate=lambda *_: login)["reason"],
                             "already_enrolled")
            with self.assertRaises(ValueError):
                pooler.prepare_slot(str(path), "ai007")

    def test_one_canonical_profile_reaches_every_slot_without_touching_logins(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            path = Path(directory) / "pool.json"
            private_write(path, json.dumps(slots.pool).encode())
            first, second = (Path(a["configurationDirectory"]) for a in slots.pool["accounts"])
            def install(config, plugins):
                private_write(config / "settings.json", json.dumps(
                    {"enabledPlugins": {f"{p}@market": True for p in plugins}}).encode())
                private_write(config / "plugins" / "installed_plugins.json", json.dumps({"version": 2, "plugins": {
                    f"{p}@market": [{"installPath": str(config / "plugins" / "cache" / "market" / p / "1.0.0")}]
                    for p in plugins}}).encode())
                for p in plugins:
                    private_write(config / "plugins" / "cache" / "market" / p / "1.0.0" / "plugin.json", p.encode())
            install(first, ["lsp-a", "lsp-b"])
            install(second, ["lsp-a", "lsp-c"])
            for config in (first, second):
                private_write(config / ".credentials.json", b"login-" + config.parent.name.encode())
            private_write(second / "skills" / "local-only" / "SKILL.md", b"x")
            private_write(second / "skills" / "synced" / "org" / "pdf" / "SKILL.md", b"provider")
            private_write(second / "CLAUDE.md", b"account instructions")
            pooler.prepare_slot(str(path), "ai009")
            with self.assertRaises(ValueError):
                pooler.sync_profile(str(path))
            self.assertIsNone(pooler.session_plugins(str(path), str(second)))

            result = pooler.sync_profile(str(path), seed=str(first))
            self.assertEqual([s["slot"] for s in result["slots"]], ["ai001", "ai002", "ai009"])
            self.assertTrue(all(s["drift"] == [] for s in result["slots"]))
            self.assertNotIn(directory, json.dumps(result))
            prepared = Path(directory) / "ai009" / "config"
            for config in (second, prepared):
                self.assertEqual(json.loads((config / "settings.json").read_text()),
                                 json.loads((first / "settings.json").read_text()))
                installed = json.loads((config / "plugins" / "installed_plugins.json").read_text())["plugins"]
                self.assertEqual(sorted(installed), ["lsp-a@market", "lsp-b@market"])
                self.assertTrue(installed["lsp-b@market"][0]["installPath"].startswith(str(config) + "/"))
                self.assertFalse((config / "plugins" / "cache" / "market" / "lsp-c").exists())
                self.assertEqual(oct(os.stat(config / "settings.json").st_mode & 0o777), "0o600")
            self.assertEqual((second / ".credentials.json").read_bytes(), b"login-ai002")
            self.assertFalse((prepared / ".credentials.json").exists())
            self.assertFalse((second / "CLAUDE.md").exists())
            self.assertFalse((second / "skills" / "local-only").exists())
            self.assertTrue((second / "skills" / "synced" / "org" / "pdf" / "SKILL.md").exists())
            self.assertEqual(len(list((second / ".profile-quarantine").glob("*/CLAUDE.md"))), 1)

            pool = pooler.load_pool(str(path))
            profile = pooler.canonical_profile(pool, str(path))
            self.assertTrue(pooler.report(pool, profile=profile)["profileConsistent"])
            private_write(second / "plugins" / "cache" / "market" / "lsp-b" / "1.0.0" / "plugin.json", b"changed")
            private_write(second / "agents" / "extra.md", b"x")
            drifted = pooler.report(pool, profile=profile)
            self.assertFalse(drifted["profileConsistent"])
            self.assertEqual(drifted["slots"][1]["profileDrift"],
                             ["plugins/cache/market/lsp-b", "extra:agents"])
            self.assertNotIn(directory, json.dumps(drifted))
            self.assertEqual(pooler.session_plugins(str(path), str(second)),
                             {"lsp-a@market": True, "lsp-b@market": True})
            install(second, ["lsp-c"])
            self.assertEqual(pooler.session_plugins(str(path), str(second)),
                             {"lsp-a@market": True, "lsp-b@market": True, "lsp-c@market": False})
            again = pooler.sync_profile(str(path))
            self.assertIn("settings.json", again["slots"][1]["changed"])
            self.assertTrue(pooler.report(pool, profile=profile)["profileConsistent"])
            self.assertEqual(pooler.prepare_slot(str(path), "ai010")["profile"], "synced")
            self.assertTrue((Path(directory) / "ai010" / "config" / "settings.json").is_file())

    def test_sync_profile_carries_the_profile_hooks_to_every_slot(self):
        # The loop guard's tool hooks live in the seat user settings, which
        # Claude Code reloads while it runs; the canonical profile carries them,
        # so a sync installs them everywhere and never drops them.
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            path = Path(directory) / "pool.json"
            private_write(path, json.dumps(slots.pool).encode())
            first, second = (Path(a["configurationDirectory"]) for a in slots.pool["accounts"])
            hook = {"hooks": [{"type": "command", "timeout": 30,
                               "command": "/usr/bin/python3 -B /opt/loop-guard/console-hook.py --dispatch /run/c"}]}
            hooks = {"PostToolUse": [hook], "PostToolUseFailure": [hook]}
            private_write(first / "settings.json", json.dumps({"enabledPlugins": {}, "hooks": hooks}).encode())
            private_write(second / "settings.json", json.dumps({"enabledPlugins": {}}).encode())
            result = pooler.sync_profile(str(path), seed=str(first))
            self.assertTrue(all(s["drift"] == [] for s in result["slots"]))
            for config in (first, second):
                self.assertEqual(json.loads((config / "settings.json").read_text())["hooks"], hooks)
            # A later sync keeps them; a slot that lost them gets them back.
            private_write(second / "settings.json", json.dumps({"enabledPlugins": {}}).encode())
            again = pooler.sync_profile(str(path))
            self.assertIn("settings.json", again["slots"][1]["changed"])
            self.assertEqual(json.loads((second / "settings.json").read_text())["hooks"], hooks)

    def test_pool_file_ignores_leftover_continuations_and_rejects_bad_slots(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            path = Path(directory) / "pool.json"
            native = str(uuid4())
            raw = {**slots.pool, "continuations": {native: {"email": "1@example.invalid", "previousScope": "a" * 64},
                                                   "not-a-session": "anything"}}
            private_write(path, json.dumps(raw).encode())
            # Retired: still a valid file, nothing chooses by it.
            pool = pooler.load_pool(str(path))
            self.assertNotIn("continuations", pool)
            first = pooler.select_account(pool, home=slots.home, workspace=slots.workspace, native=native,
                                          resumed=False, original={"email": "0@example.invalid",
                                          "configurationDirectory": None, "binary": "/legacy"},
                                          authenticate=slots.authenticate)
            private_write(slots.transcript(0 if first["slot"] == "ai001" else 1, native)[1], b'{"turn":1}\n')
            again = pooler.select_account(pool, home=slots.home, workspace=slots.workspace, native=native,
                                          resumed=True, scope="a" * 64, original={"email": "0@example.invalid",
                                          "configurationDirectory": None, "binary": "/legacy"},
                                          authenticate=slots.authenticate)
            self.assertEqual((again["slot"], again.get("previousScope")), (first["slot"], None))
            with pooler.closing(pooler.database(pool)) as db:
                self.assertEqual(db.execute("SELECT key, detail FROM journal WHERE kind='pool_configuration_leftover'")
                                 .fetchall(), [("continuations", '{"why": "retired_and_ignored"}')])
            raw["accounts"][1]["slot"] = "ai001"
            private_write(path, json.dumps(raw).encode())
            with self.assertRaises(ValueError):
                pooler.load_pool(str(path))
            os.chmod(path, 0o644)
            with self.assertRaises(ValueError):
                pooler.load_pool(str(path))

    def test_session_status_names_the_pinned_slot_and_its_current_windows_only(self):
        with tempfile.TemporaryDirectory() as directory:
            pool = {"stateDirectory": directory, "binary": "/claude",
                    "accounts": [{"slot": "ai001", "email": "a@example.invalid", "configurationDirectory": "/cfg/a"},
                                 {"slot": "ai002", "email": "b@example.invalid", "configurationDirectory": "/cfg/b"}]}
            native = str(uuid4())
            self.assertEqual(pooler.session_status(pool, native, "a@example.invalid"), {})
            pooler.select_account(pool, home=directory, workspace=directory, native=native, resumed=False,
                                  original={"email": "a@example.invalid", "configurationDirectory": None,
                                            "binary": "/claude"}, authenticate=lambda *_: True)
            now = int(time.time())
            pooler.record_usage(pool, native, [
                {"window": "five_hour", "status": "allowed", "utilization": 0.38, "resetsAt": now + 3600},
                {"window": "seven_day", "status": "allowed_warning", "utilization": 0.81, "resetsAt": now + 86400},
                {"window": "seven_day_opus", "status": "allowed", "utilization": 0.1, "resetsAt": now + 86400},
            ])
            status = pooler.session_status(pool, native, "a@example.invalid")
            self.assertEqual(status["slot"], "ai001")
            self.assertTrue(status["sameAccount"])
            self.assertEqual(set(status["windows"]), {"five_hour", "seven_day"})
            self.assertEqual(status["windows"]["five_hour"]["utilization"], 0.38)
            self.assertNotIn("example.invalid", json.dumps(status))
            self.assertFalse(pooler.session_status(pool, native, "b@example.invalid")["sameAccount"])
            # A window whose reset has passed is no longer current.
            later = pooler.session_status(pool, native, now=now + 7200)
            self.assertEqual(set(later["windows"]), {"seven_day"})

    def test_config_status_names_the_console_slot_by_its_configuration_directory(self):
        with tempfile.TemporaryDirectory() as directory:
            pool = {"stateDirectory": directory, "binary": "/claude",
                    "accounts": [{"slot": "ai001", "email": "a@example.invalid", "configurationDirectory": "/cfg/a"},
                                 {"slot": "ai003", "email": "c@example.invalid", "configurationDirectory": "/cfg/c"}]}
            self.assertEqual(pooler.config_status(pool, "/cfg/other", "c@example.invalid"), {})
            status = pooler.config_status(pool, "/cfg/c", "c@example.invalid")
            self.assertEqual(status, {"slot": "ai003", "sameAccount": True, "windows": {}})
            self.assertFalse(pooler.config_status(pool, "/cfg/c", "a@example.invalid")["sameAccount"])


class LoginEndTest(unittest.TestCase):
    """A slot's login ends 30 days after its sign-in; one incident per slot warns a person 5 days before."""
    BINDING = {"producer_id": "claude-pool", "receiving_scope": "scope:body", "resource_ref": "pool:host"}
    DAY = 86400

    def watch(self, slots, now):
        with pooler.Transaction(slots.pool) as db:
            pooler.login_watch(db, slots.pool, now)
        with pooler.closing(pooler.database(slots.pool)) as db:
            return db.execute("SELECT key,state,reason,detail FROM breaker_alerts WHERE tier='login' ORDER BY id"
                              ).fetchall()

    def config(self, slots, index):
        return slots.pool["accounts"][index]["configurationDirectory"]

    def test_report_says_each_slots_days_left_and_an_unreadable_date_is_never_fine(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            now = int(time.time())
            ends = now + 20 * self.DAY
            FakeSlots.login(self.config(slots, 0), ends)
            FakeSlots.login(self.config(slots, 1), now + self.DAY)       # inside the three-day window
            (Path(self.config(slots, 2)) / ".credentials.json").unlink()
            report = pooler.report(slots.pool, now=now)
            first, second, third = (s["loginEnd"] for s in report["slots"])
            self.assertEqual(first, {"state": "ok", "endsAt": ends, "earliestEndAt": ends - 3 * self.DAY,
                                     "daysLeft": 17.0})
            self.assertEqual((second["state"], second["daysLeft"]), ("ended", -2.0))
            self.assertEqual(report["slots"][1]["state"], "login_required")
            self.assertEqual(third, {"state": "unreadable", "endsAt": None, "earliestEndAt": None,
                                     "daysLeft": None})
            self.assertNotIn("fixture", json.dumps(report))

    def test_one_incident_per_slot_opens_five_days_before_the_earliest_end_and_closes_when_the_date_moves(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            now = int(time.time())
            ends = now + 9 * self.DAY            # earliest end in six days: not yet
            FakeSlots.login(self.config(slots, 0), ends)
            self.assertEqual(self.watch(slots, now), [])
            later = now + self.DAY + 1           # earliest end now under five days away
            rows = self.watch(slots, later)
            self.assertEqual([(k, s, r) for k, s, r, _ in rows], [("pool-login-ai001", "open", "login_ending")])
            self.assertEqual(json.loads(rows[0][3])["endsAt"], ends)
            self.assertEqual(len(self.watch(slots, later + 3600)), 1)     # still one incident
            # Past the earliest end the same incident is raised once.
            past = ends - 3 * self.DAY + 60
            rows = self.watch(slots, past)
            self.assertEqual([(s, r) for _, s, r, _ in rows], [("open", "login_ending"), ("ended", "login_ended")])
            self.assertEqual(len(self.watch(slots, past + 60)), 2)
            # A person signs in again: the date moves, the incident closes; nothing reopens 30 days out.
            FakeSlots.login(self.config(slots, 0), past + 30 * self.DAY)
            rows = self.watch(slots, past + 120)
            self.assertEqual([(s, r) for _, s, r, _ in rows][-1], ("resolved", "login_renewed"))
            self.assertEqual(len(self.watch(slots, past + 180)), 3)

    def test_unreadable_opens_its_own_incident_and_never_closes_an_open_one(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=1)
            now = int(time.time())
            credentials = Path(self.config(slots, 0)) / ".credentials.json"
            FakeSlots.login(self.config(slots, 0), now + 4 * self.DAY)
            self.assertEqual(len(self.watch(slots, now)), 1)
            credentials.write_text("{")                                  # caught mid-write
            self.assertEqual([(s, r) for _, s, r, _ in self.watch(slots, now + 60)], [("open", "login_ending")])
            FakeSlots.login(self.config(slots, 0), now + 30 * self.DAY)
            self.assertEqual(self.watch(slots, now + 120)[-1][1:3], ("resolved", "login_renewed"))
            credentials.unlink()
            rows = self.watch(slots, now + 180)
            self.assertEqual(rows[-1][1:3], ("open", "login_unreadable"))
            FakeSlots.login(self.config(slots, 0), now + 30 * self.DAY)
            self.assertEqual(self.watch(slots, now + 240)[-1][1:3], ("resolved", "login_readable"))

    def test_slots_that_leave_the_pool_first_are_not_watched(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=3)
            now = int(time.time())
            for index in range(3):
                FakeSlots.login(self.config(slots, index), now + 4 * self.DAY)
            # Earliest end in one day, latest in four.
            slots.pool["accounts"][0]["expiresAt"] = now - 60             # retired by the owner
            slots.pool["accounts"][1]["expiresAt"] = now + self.DAY // 2  # leaves before its login can end
            slots.pool["accounts"][2]["expiresAt"] = now + 2 * self.DAY   # still here when it can end: warned
            self.assertEqual([k for k, *_ in self.watch(slots, now)], ["pool-login-ai003"])
            # A retired slot whose date cannot be read lets its incident go.
            (Path(self.config(slots, 2)) / ".credentials.json").unlink()
            self.watch(slots, now + 30)
            slots.pool["accounts"][2]["expiresAt"] = now + 40
            self.assertEqual(self.watch(slots, now + 60)[-1][:3], ("pool-login-ai003", "resolved", "slot_leaves"))
            slots.pool["accounts"][2]["expiresAt"] = now + 2 * self.DAY
            FakeSlots.login(self.config(slots, 2), now + 4 * self.DAY)
            self.watch(slots, now + 60)
            del slots.pool["accounts"][2]                                # removed from the pool file
            self.assertEqual(self.watch(slots, now + 60)[-1][:3], ("pool-login-ai003", "resolved", "slot_removed"))

    def test_a_number_that_is_not_a_date_reads_unreadable_for_that_slot_only(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            now = int(time.time())
            path = Path(self.config(slots, 0)) / ".credentials.json"
            for bad in ('1e999', '-1', 'true', '"soon"', '1e400', 'null'):
                path.unlink()
                private_write(path, ('{"claudeAiOauth": {"refreshTokenExpiresAt": %s}}' % bad).encode())
                report = pooler.report(slots.pool, now=now)
                self.assertEqual([s["loginEnd"]["state"] for s in report["slots"]], ["unreadable", "ok"], bad)
            records = pooler.breaker_alerts(slots.pool, **self.BINDING)
            self.assertEqual([r["key"] for r in records], ["pool-login-ai001"])
            self.assertIn("cannot be read", records[0]["incident"]["summary"])

    def test_every_opening_is_its_own_incident_even_within_one_second(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=1)
            now = int(time.time())
            path = Path(self.config(slots, 0)) / ".credentials.json"
            path.unlink()
            self.watch(slots, now)                                          # unreadable: opening 1
            FakeSlots.login(self.config(slots, 0), now + 4 * self.DAY)
            self.watch(slots, now)                                          # same second: resolve 1, open 2
            records = pooler.breaker_alerts(slots.pool, **self.BINDING)
            incidents = [(r["incident"]["incident_id"], r["incident"]["revision"]) for r in records]
            self.assertEqual([revision for _, revision in incidents], [1, 3, 1])
            self.assertEqual(incidents[0][0], incidents[1][0])
            self.assertNotEqual(incidents[0][0], incidents[2][0])
            self.assertEqual(len({r["incident"]["source_at"] for r in records[:2]}), 1)

    def test_incident_names_the_slot_and_asks_a_person_without_account_or_token(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=1)
            now = int(time.time())
            FakeSlots.login(self.config(slots, 0), now + 6 * self.DAY)
            records = pooler.breaker_alerts(slots.pool, **self.BINDING)
            self.assertEqual(len(records), 1)
            incident = records[0]["incident"]
            self.assertEqual((incident["phase"], incident["problem_code"], incident["severity"], incident["revision"]),
                             ("claude-pool-login", "authentication_failed", "warning", 1))
            self.assertEqual(incident["operation_id"], "claude-pool__pool-login-ai001")
            self.assertIn("ai001", incident["summary"])
            self.assertIn("days left", incident["summary"])
            self.assertIn("signs in again", incident["action"])
            for private in ("example.invalid", "fixture", self.config(slots, 0)):
                self.assertNotIn(private, json.dumps(incident))
            FakeSlots.login(self.config(slots, 0), now + 30 * self.DAY)
            resolved = pooler.breaker_alerts(slots.pool, after=records[0]["id"], **self.BINDING)[0]["incident"]
            self.assertEqual((resolved["incident_id"], resolved["revision"], resolved["processing_state"]),
                             (incident["incident_id"], 3, "resolved"))


class ConsoleStatusLineTest(unittest.TestCase):
    def test_keeps_reported_windows_with_their_time_and_never_invents_missing_ones(self):
        spec = importlib.util.spec_from_file_location(
            "console_statusline", Path(__file__).with_name("console-statusline.py"))
        recorder = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(recorder)
        native = str(uuid4())
        first = recorder.merge({}, {"session_id": native, "model": {"id": "claude-opus-5-5"},
                                    "rate_limits": {"five_hour": {"used_percentage": 23, "resets_at": 2_000_000_000},
                                                    "seven_day": {"used_percentage": 140, "resets_at": 2_000_000_000}},
                                    "context_window": {"used_percentage": 41}}, 100)
        self.assertEqual(first["limits"], {"five_hour": {"usedPercent": 23.0, "resetsAt": 2_000_000_000,
                                                         "observedAt": 100}})
        self.assertEqual(first["context"], {"usedPercent": 41.0, "observedAt": 100})
        later = recorder.merge(first, {"session_id": native, "rate_limits": {
            "seven_day": {"used_percentage": 64, "resets_at": 2_000_000_000_000}}}, 200)
        self.assertEqual(later["limits"]["five_hour"]["observedAt"], 100)
        self.assertEqual(later["limits"]["seven_day"], {"usedPercent": 64.0, "resetsAt": 2_000_000_000,
                                                        "observedAt": 200})
        # Another native session's context is not this one's.
        self.assertNotIn("context", recorder.merge(later, {"session_id": str(uuid4())}, 300))


def transcript_rows(*rows):
    return b"".join(json.dumps(row).encode() + b"\n" for row in rows)


def stamp(at):
    return time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(at))


def user_text(text, meta=False, at=None):
    return {"type": "user", "isMeta": meta, "timestamp": stamp(at or time.time() - 60),
            "message": {"role": "user", "content": [{"type": "text", "text": text}]}}


def answer(ident, tokens=1000, at=None):
    return {"type": "assistant", "timestamp": stamp(at or time.time() - 60),
            "message": {"id": ident, "role": "assistant", "usage": {"input_tokens": tokens, "output_tokens": 10}}}


def contract():
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
    from dashboard.alerts_contract import validate
    return validate


class PoolBreakerTest(unittest.TestCase):
    """The pool breaker: no seat move for automatic work, alerts, the velocity hold and releases."""

    KEY = "body-a:11111111-2222-3333-4444-555555555555"
    BINDING = {"producer_id": "pool-breaker", "receiving_scope": "scope-a", "resource_ref": "claude-pool"}

    def test_turn_text_is_classified_from_claude_code_and_gateway_markers(self):
        reminder = "<system-reminder>context</system-reminder>"
        cases = {"Please fix the test": "human", reminder + "\nhello": "human",
                 "Stop hook feedback:\n[goal] keep going": "continuation",
                 "Stop hook blocking error from command \"x\": not done": "continuation",
                 "[Gateway goal, round 4] A goal set in the paired human's chain": "continuation",
                 "<task-notification>done</task-notification>": "automatic", reminder: "automatic",
                 "<command-name>/clear</command-name>": "command"}
        for text, kind in cases.items():
            self.assertEqual(pooler.classify_text(text), kind, text)
        self.assertEqual(pooler.message_kind({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "t", "content": "ok"}, {"type": "text", "text": "hi"}]}), "tool")
        self.assertEqual(pooler.turn_digest(reminder + "  hello \n"), pooler.turn_digest("hello"))
        for key in (self.KEY, "11111111-2222-3333-4444-555555555555", "a-b:x_y-z"):
            self.assertEqual(pooler.operation_key(pooler.alert_operation(key)), key)

    def test_an_automatic_session_keeps_its_seat_but_is_never_moved_until_a_human_or_the_owner(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            slots.pool["breaker"] = {"loopAware": False}  # the counters decide (owner opt-out)
            now = int(time.time())
            observe = lambda kind, fp=None: pooler.breaker_observe(
                slots.pool, key=self.KEY, kind=kind, fingerprint=fp, now=now)
            lease = lambda **extra: pooler.lease(slots.pool, key=self.KEY, now=now, guard=True, **extra)
            self.assertEqual(observe("human", "h1"), {"held": False})
            first = lease()
            # Two continuations and their tool loops: a move is still allowed.
            for index in range(2):
                observe("continuation", f"c{index}")
                observe("tool")
            self.assertEqual(observe("continuation", "c1"), {"held": False})  # a retry is not a new turn
            second = lease(exclude=[first["slot"]])
            self.assertTrue(second["moved"])
            # The third consecutive continuation makes the session automatic.
            self.assertEqual(observe("continuation", "c2"), {"held": False, "runaway": "continuations"})
            # Its current seat keeps serving it: requests are never refused for this.
            for _ in range(3):
                self.assertEqual(observe("tool")["held"], False)
                self.assertEqual(lease()["slot"], second["slot"])
            # Once that seat runs out, the move is refused and alerted once.
            for _ in range(2):
                refused = lease(exclude=[second["slot"]])
                self.assertEqual((refused["reason"], refused["refused"]),
                                 (pooler.FAILOVER_REFUSED, "continuations"))
            self.assertEqual(lease()["slot"], second["slot"])  # the pin never moved
            self.assertEqual(pooler.report(slots.pool, now=now)["openBreakerAlerts"],
                             [{"key": self.KEY, "tier": "failover", "since": now}])
            # A human message allows the move again and resolves the alert.
            self.assertEqual(observe("human", "h2"), {"held": False})
            self.assertTrue(lease(exclude=[second["slot"]])["moved"])
            records = pooler.breaker_alerts(slots.pool, **self.BINDING)
            self.assertEqual([(r["tier"], r["state"], r["reason"]) for r in records],
                             [("failover", "open", "failover_continuations"), ("failover", "resolved", "human")])
            self.assertEqual(records[0]["incident"]["incident_id"], records[1]["incident"]["incident_id"])
            self.assertEqual([r["incident"]["revision"] for r in records], [1, 2])
            self.assertEqual(pooler.operation_key(records[0]["incident"]["operation_id"]), self.KEY)
            validate = contract()
            for record in records:
                validate(record["incident"], "IncidentInput")
                self.assertNotEqual(record["incident"]["severity"], "critical")
                self.assertNotIn("example.invalid", json.dumps(record))

    def test_only_sustained_velocity_holds_and_volume_only_alerts(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            slots.pool["breaker"] = {"perMinute": 5, "requests": 8, "tokens": 10_000,
                                     "alertRequests": 1000, "alertTokens": 10 ** 9}
            now = int(time.time())
            pooler.breaker_observe(slots.pool, key=self.KEY, kind="human", fingerprint="h", now=now)
            # A loop inside one human-started turn: no Stop event ever fires.
            results = [pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now) for _ in range(5)]
            self.assertEqual((results[-1]["reason"], results[-1]["held"]), (pooler.BREAKER_HELD, "velocity"))
            self.assertEqual(pooler.release(slots.pool, self.KEY, now=now), {"key": self.KEY, "released": True})
            self.assertEqual(pooler.release(slots.pool, self.KEY, now=now)["released"], False)
            # Volume (requests and tokens since the human) never stops the session: it alerts once.
            for minute in range(1, 11):
                self.assertEqual(pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool",
                                                        now=now + 60 * minute)["held"], False)
                pooler.breaker_spend(slots.pool, key=self.KEY, tokens=5_000, slot="ai001", now=now + 60 * minute)
            volume = [r for r in pooler.breaker_alerts(slots.pool) if r["tier"] == "volume"]
            self.assertEqual([(r["state"], r["reason"]) for r in volume], [("open", "tokens")])
            self.assertEqual(volume[0]["detail"]["slot"], "ai001")
            pooler.breaker_observe(slots.pool, key=self.KEY, kind="human", fingerprint="h2", now=now + 700)
            self.assertEqual([r["state"] for r in pooler.breaker_alerts(slots.pool) if r["tier"] == "volume"],
                             ["open", "resolved"])
            with self.assertRaises(ValueError):
                pooler.release(slots.pool, "not a key")

    def test_high_spend_alerts_once_per_window_and_resolves_when_the_window_falls_back(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            slots.pool["breaker"] = {"alertRequests": 4, "alertTokens": 50_000, "alertWindow": 600,
                                     "requests": 1000, "tokens": 10 ** 9, "perMinute": 1000}
            now = int(time.time())
            # The human message is past the grace (900 s); the window counts from its end.
            pooler.breaker_observe(slots.pool, key=self.KEY, kind="human", fingerprint="h", now=now - 1000,
                                   context={"harness": "claude-code", "repeatedToolError": 3})
            for index in range(6):
                pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now + index)
                pooler.breaker_spend(slots.pool, key=self.KEY, tokens=1000, slot="ai002", now=now + index)
            spend = [r for r in pooler.breaker_alerts(slots.pool) if r["tier"] == "spend"]
            self.assertEqual(len(spend), 1)  # one incident per session and window
            detail = spend[0]["detail"]
            self.assertEqual((detail["windowRequests"], detail["slot"], detail["repeatedToolError"],
                              detail["harness"], detail["minutesSinceHuman"]), (4, "ai002", 3, "claude-code", 16))
            self.assertEqual(pooler.report(slots.pool, now=now)["openBreakerAlerts"][0]["tier"], "spend")
            pooler.breaker_sweep(slots.pool, now=now + 700)
            records = pooler.breaker_alerts(slots.pool, **self.BINDING)
            spend = [r for r in records if r["tier"] == "spend"]
            self.assertEqual([(r["state"], r["reason"]) for r in spend], [("open", "spend"), ("resolved", "fell_back")])
            self.assertEqual(spend[0]["incident"]["severity"], "warning")
            self.assertEqual(spend[1]["incident"]["processing_state"], "resolved")
            for index in range(5):
                pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now + 800 + index)
            self.assertEqual(len([r for r in pooler.breaker_alerts(slots.pool, after=spend[1]["id"])
                                  if r["tier"] == "spend"]), 1)

    GRACE = {"alertRequests": 60, "alertTokens": 10 ** 9, "alertWindow": 600, "humanGrace": 900,
             "requests": 10 ** 6, "tokens": 10 ** 12, "perMinute": 10 ** 6}

    def spend_records(self, pool):
        return [(r["state"], r["reason"]) for r in pooler.breaker_alerts(pool) if r["tier"] == "spend"]

    def test_no_spend_alert_within_the_human_grace_even_at_a_high_rate(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            slots.pool["breaker"] = dict(self.GRACE)
            now = int(time.time())
            pooler.breaker_observe(slots.pool, key=self.KEY, kind="human", fingerprint="h", now=now)
            # 32 requests a minute for 14 minutes: a human-asked turn with subagents.
            for second in range(0, 840, 2):
                pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now + second)
                pooler.breaker_spend(slots.pool, key=self.KEY, tokens=10_000, slot="ai001", now=now + second)
            pooler.breaker_sweep(slots.pool, now=now + 899)
            self.assertEqual(self.spend_records(slots.pool), [])

    def test_spend_alert_after_the_grace_counts_only_requests_after_it(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            slots.pool["breaker"] = dict(self.GRACE)
            # breaker_alerts sweeps at the wall clock: the sequence ends now.
            now = int(time.time()) - 1500
            pooler.breaker_observe(slots.pool, key=self.KEY, kind="human", fingerprint="h", now=now)
            # A burst right after the human message (more than alertRequests in the
            # last window before the grace ends), then a sustained 12 a minute.
            for second in range(300, 900):
                pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now + second)
            self.assertEqual(self.spend_records(slots.pool), [])
            pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now + 900)
            self.assertEqual(self.spend_records(slots.pool), [])  # the burst is not counted after the grace
            opened = None
            for second in range(905, 1500, 5):
                pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now + second)
                if opened is None and self.spend_records(slots.pool):
                    opened = second
            self.assertEqual(opened, 900 + 60 * 5)  # the 60th request after the grace
            spend = [r for r in pooler.breaker_alerts(slots.pool) if r["tier"] == "spend"]
            self.assertEqual([(r["state"], r["reason"]) for r in spend], [("open", "spend")])
            self.assertEqual((spend[0]["detail"]["windowRequests"], spend[0]["detail"]["minutesSinceHuman"]),
                             (60, 20))

    def test_open_spend_alert_resolves_on_a_human_message_or_within_the_grace(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            slots.pool["breaker"] = dict(self.GRACE)
            # breaker_alerts sweeps at the wall clock: the sequence ends now.
            now = int(time.time()) - 400
            pooler.breaker_observe(slots.pool, key=self.KEY, kind="human", fingerprint="h", now=now - 2000)
            for index in range(60):
                pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now + index)
            self.assertEqual(self.spend_records(slots.pool), [("open", "spend")])
            # A human message resolves it, and its turn opens nothing within the grace.
            pooler.breaker_observe(slots.pool, key=self.KEY, kind="human", fingerprint="h2", now=now + 100)
            for index in range(100):
                pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now + 100 + index)
            self.assertEqual(self.spend_records(slots.pool), [("open", "spend"), ("resolved", "human")])
            # An alert opened under the older rule (no grace) inside a human's grace
            # resolves as human_recent: on the session's next request ...
            slots.pool["breaker"] = {**self.GRACE, "humanGrace": 1}
            pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now + 300)
            self.assertEqual(self.spend_records(slots.pool)[-1], ("open", "spend"))
            slots.pool["breaker"] = dict(self.GRACE)
            pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now + 301)
            self.assertEqual(self.spend_records(slots.pool)[-1], ("resolved", "human_recent"))
            # ... or on the sweep, while the session sends nothing.
            slots.pool["breaker"] = {**self.GRACE, "humanGrace": 1}
            pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now + 302)
            self.assertEqual(self.spend_records(slots.pool)[-1], ("open", "spend"))
            slots.pool["breaker"] = dict(self.GRACE)
            pooler.breaker_sweep(slots.pool, now=now + 303)
            self.assertEqual(self.spend_records(slots.pool)[-1], ("resolved", "human_recent"))
            self.assertEqual(len(self.spend_records(slots.pool)), 6)

    def test_volume_tier_is_unchanged_by_the_human_grace(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            slots.pool["breaker"] = {**self.GRACE, "requests": 100, "alertRequests": 1000}
            now = int(time.time())
            pooler.breaker_observe(slots.pool, key=self.KEY, kind="human", fingerprint="h", now=now)
            for index in range(100):
                pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now + index)
            volume = [r for r in pooler.breaker_alerts(slots.pool) if r["tier"] == "volume"]
            self.assertEqual([(r["state"], r["reason"]) for r in volume], [("open", "requests")])
            self.assertEqual(volume[0]["detail"]["minutesSinceHuman"], 1)
            pooler.breaker_sweep(slots.pool, now=now + 200)
            pooler.breaker_observe(slots.pool, key=self.KEY, kind="human", fingerprint="h2", now=now + 200)
            self.assertEqual([r["state"] for r in pooler.breaker_alerts(slots.pool) if r["tier"] == "volume"],
                             ["open", "resolved"])

    def test_broker_refuses_the_move_of_an_automatic_session_but_never_its_turns_on_its_seat(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            slots.pool["breaker"] = {"tokens": 3_000, "loopAware": False}
            native = str(uuid4())
            # The human's turn starts before its transcript rows (written a minute ago).
            first = slots.select(native, humanOriginal=True, now=int(time.time()) - 100)
            _, path, _ = slots.transcript(0, native)
            rows = [user_text("Please fix the test"), answer("m1")]
            for index in range(3):
                rows += [user_text("Stop hook feedback:\nkeep going", meta=True), answer(f"m{index + 2}")]
            private_write(path, transcript_rows(*rows))
            self.assertEqual(pooler.transcript_activity(path), {"continuations": 3, "requests": 4, "tokens": 4040})
            self.assertEqual(pooler.transcript_activity(path, since=int(time.time())),
                             {"continuations": 0, "requests": 0, "tokens": 0})
            # Its seat is usable: the automatic turn runs there; the volume only alerts.
            kept = slots.select(native, resumed=True, scope="a" * 64, humanOriginal=False)
            self.assertEqual(kept["email"], first["email"])
            self.assertEqual([r["tier"] for r in pooler.breaker_alerts(slots.pool)], ["volume"])
            reset = int(time.time()) + 600
            pooler.record_limit(slots.pool, native, reset)
            # The seat ran out: the automatic turn waits for it, it is not moved.
            waiting = slots.select(native, resumed=True, scope="a" * 64, humanOriginal=False)
            self.assertEqual(waiting, {"reason": "claude_pinned_subscription_unavailable", "resetsAt": reset,
                                       "failoverRefused": "continuations"})
            capacity = pooler.capacity_status(slots.pool, native=native, home=slots.home, workspace=slots.workspace,
                                              original={"email": first["email"], "configurationDirectory": None,
                                                        "binary": "/claude"}, authenticate=slots.authenticate)
            self.assertNotIn("held", capacity)
            # The owner's release allows the move; the transcript before it no longer counts.
            subprocess.run([sys.executable, "-B", str(Path(__file__).with_name("account-pool.py")), "release",
                            str(self.pool_file(slots)), native], check=True, capture_output=True)
            self.assertIn("handoff", slots.select(native, resumed=True, scope="a" * 64, humanOriginal=False))
            # A human original always moves; a caller without the marker keeps today's behaviour.
            self.assertIn("handoff", slots.select(native, resumed=True, scope="a" * 64, humanOriginal=True))
            self.assertIn("handoff", slots.select(native, resumed=True, scope="a" * 64))
            self.assertEqual([(r["tier"], r["state"]) for r in pooler.breaker_alerts(slots.pool)],
                             [("volume", "open"), ("failover", "open"), ("volume", "resolved"),
                              ("failover", "resolved")])

    def test_declared_turn_origins_are_hashes_only(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            digest = pooler.turn_digest("a peer message")
            pooler.declare_origin(slots.pool, key=self.KEY, digest=digest, origin="automatic")
            self.assertEqual(pooler.declared_origin(slots.pool, key=self.KEY, digest=digest), "automatic")
            self.assertIsNone(pooler.declared_origin(slots.pool, key="body-b:x", digest=digest))
            for bad in ({"digest": "x" * 64, "origin": "human"}, {"digest": digest, "origin": "peer"}):
                with self.assertRaises(ValueError):
                    pooler.declare_origin(slots.pool, key=self.KEY, **bad)

    def test_drain_forwards_each_incident_once_and_retries_after_a_failure(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            config = Path(directory) / "alerts.json"
            private_write(config, json.dumps(self.BINDING).encode())
            self.assertEqual(pooler.breaker_drain(slots.pool), {"state": "not_configured"})
            slots.pool["breakerAlerts"] = str(config)
            now = int(time.time())
            slots.pool["breaker"] = {"perMinute": 1}
            for _ in range(2):
                pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now)
            pooler.release(slots.pool, self.KEY, now=now)
            sent, failing = [], [True]
            def publish(cfg, incident):
                contract()(incident, "IncidentInput")
                if failing[0]:
                    failing[0] = False
                    raise OSError("down")
                sent.append((incident["incident_id"], incident["revision"]))
            self.assertEqual(pooler.breaker_drain(slots.pool, publish=publish)["state"], "unavailable")
            self.assertEqual(pooler.breaker_drain(slots.pool, publish=publish),
                             {"state": "delivered", "delivered": 2, "rejected": 0, "pending": 0})
            self.assertEqual(pooler.breaker_drain(slots.pool, publish=publish)["delivered"], 0)
            self.assertEqual([revision for _, revision in sent], [1, 2])
            self.assertEqual(len({incident for incident, _ in sent}), 1)

    def test_a_record_alerts_refuses_never_holds_the_ones_after_it(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            config = Path(directory) / "alerts.json"
            private_write(config, json.dumps(self.BINDING).encode())
            slots.pool["breakerAlerts"] = str(config)
            now = int(time.time())
            slots.pool["breaker"] = {"perMinute": 1}
            for _ in range(2):
                pooler.breaker_observe(slots.pool, key=self.KEY, kind="tool", now=now)
            pooler.release(slots.pool, self.KEY, now=now)
            sent = []
            def publish(cfg, incident):
                if incident["revision"] == 1:
                    raise Exception("revision_conflict")      # as dashboard.alerts.AlertsUnavailable
                sent.append(incident["revision"])
            self.assertEqual(pooler.breaker_drain(slots.pool, publish=publish),
                             {"state": "delivered", "delivered": 1, "rejected": 1, "pending": 0})
            self.assertEqual(sent, [2])
            with pooler.closing(pooler.database(slots.pool)) as db:
                kinds = [e["kind"] for e in pooler.journal_entries(db)]
                self.assertIn("alert_rejected", kinds)
            self.assertEqual(pooler.breaker_drain(slots.pool, publish=publish)["delivered"], 0)

    def pool_file(self, slots):
        path = Path(slots.root) / "pool.json"
        private_write(path, json.dumps(slots.pool).encode())
        return path

    def test_pool_file_breaker_bounds_are_validated(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            for bad in ({"turns": 0}, {"unknown": 1}, {"tokens": "many"}, [], {"loopAware": 1}, {"turns": True}):
                slots.pool["breaker"] = bad
                with self.assertRaises(ValueError):
                    pooler.load_pool(str(self.pool_file(slots)))
            slots.pool["breaker"] = {"turns": 4}
            slots.pool["breakerAlerts"] = "relative.json"
            with self.assertRaises(ValueError):
                pooler.load_pool(str(self.pool_file(slots)))
            del slots.pool["breakerAlerts"]
            self.assertEqual(pooler.breaker_settings(pooler.load_pool(str(self.pool_file(slots))))["turns"], 4)
            self.assertIs(pooler.breaker_settings(pooler.load_pool(str(self.pool_file(slots))))["loopAware"], True)
            slots.pool["breaker"] = {"loopAware": False}
            self.assertIs(pooler.breaker_settings(pooler.load_pool(str(self.pool_file(slots))))["loopAware"], False)

    def test_a_valid_loop_rotates_and_only_a_stuck_one_keeps_its_seat(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            now = int(time.time())
            observe = lambda kind, fp=None: pooler.breaker_observe(
                slots.pool, key=self.KEY, kind=kind, fingerprint=fp, now=now)
            lease = lambda **extra: pooler.lease(slots.pool, key=self.KEY, now=now, guard=True, **extra)
            observe("human", "h1")
            first = lease()
            # A long automatic loop (goal continuations, tool calls) nobody judged stuck.
            for index in range(12):
                observe("continuation", f"c{index}")
                observe("tool")
            self.assertEqual(observe("tool"), {"held": False})
            second = lease(exclude=[first["slot"]])
            self.assertTrue(second["moved"])
            # The loop guard's progress verdict: still a valid loop, it still moves.
            self.assertEqual(pooler.loop_verdict(slots.pool, key=self.KEY, verdict="valid",
                                                 decision="decider_progress", now=now), "valid")
            third = lease(exclude=[second["slot"]])
            self.assertTrue(third["moved"])
            # Judged stuck (the same failure repeating): it keeps its seat and is never moved.
            pooler.loop_verdict(slots.pool, key=self.KEY, verdict="stuck", decision="tool_loop_feedback", now=now)
            self.assertEqual(observe("tool"), {"held": False, "runaway": "loop_stuck"})
            self.assertEqual(lease()["slot"], third["slot"])
            refused = lease(exclude=[third["slot"]])
            self.assertEqual((refused["reason"], refused["refused"]), (pooler.FAILOVER_REFUSED, "loop_stuck"))
            report = pooler.report(slots.pool, now=now)
            self.assertEqual([(s["key"], s["decision"]) for s in report["stuckSessions"]],
                             [(self.KEY, "tool_loop_feedback")])
            self.assertEqual(report["openBreakerAlerts"], [{"key": self.KEY, "tier": "failover", "since": now}])
            # A later progress verdict lets it rotate again.
            pooler.loop_verdict(slots.pool, key=self.KEY, verdict="valid", decision="decider_progress", now=now)
            self.assertTrue(lease(exclude=[third["slot"]])["moved"])
            # Stuck again, then a human message: the judgment ends with the human's turn.
            pooler.loop_verdict(slots.pool, key=self.KEY, verdict="stuck", decision="goal_repeating", now=now)
            observe("human", "h2")
            self.assertEqual(pooler.report(slots.pool, now=now)["stuckSessions"], [])
            self.assertIn("moved", lease(exclude=[third["slot"]]))
            records = pooler.breaker_alerts(slots.pool, **self.BINDING)
            self.assertEqual([(r["tier"], r["state"], r["reason"]) for r in records],
                             [("failover", "open", "failover_loop_stuck"), ("failover", "resolved", "human")])
            self.assertIn("stuck or repeating", records[0]["incident"]["summary"])
            for bad in ({"verdict": "loop"}, {"verdict": "stuck", "decision": "Free text"}):
                with self.assertRaises(ValueError):
                    pooler.loop_verdict(slots.pool, key=self.KEY, **bad)
            with self.assertRaises(ValueError):
                pooler.loop_verdict(slots.pool, key="not a key", verdict="stuck")

    def test_broker_moves_a_valid_loop_and_refuses_a_stuck_one(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            native = str(uuid4())
            first = slots.select(native, humanOriginal=True, now=int(time.time()) - 100)
            _, path, _ = slots.transcript(0, native)
            rows = [user_text("Please fix the test"), answer("m1")]
            for index in range(5):
                rows += [user_text("Stop hook feedback:\nkeep going", meta=True), answer(f"m{index + 2}")]
            private_write(path, transcript_rows(*rows))
            for _ in range(9):  # more automatic turns than the counters' bound
                slots.select(native, resumed=True, scope="a" * 64, humanOriginal=False)
            pooler.record_limit(slots.pool, native, int(time.time()) + 600)
            # Its seat ran out: an automatic loop nobody judged stuck is offered the next seat.
            moved = slots.select(native, resumed=True, scope="a" * 64, humanOriginal=False)
            self.assertIn("handoff", moved)
            self.assertNotEqual(moved["handoff"]["to"]["email"], first["email"])
            # The loop guard judged it stuck: it waits for its own seat instead.
            subprocess.run([sys.executable, "-B", str(Path(__file__).with_name("account-pool.py")), "loop-verdict",
                            str(self.pool_file(slots)), native, "stuck", "goal_loop"], check=True,
                           capture_output=True)
            waiting = slots.select(native, resumed=True, scope="a" * 64, humanOriginal=False)
            self.assertEqual(waiting["failoverRefused"], "loop_stuck")
            self.assertNotIn("handoff", waiting)
            # A human original ends the judgment and moves it.
            self.assertIn("handoff", slots.select(native, resumed=True, scope="a" * 64, humanOriginal=True))


class FloatingFloorTest(unittest.TestCase):
    """Every slot floats above FLOAT_FLOOR; the reserve below it is spent only when no slot is above it."""
    BINDING = {"producer_id": "claude-pool", "receiving_scope": "scope:body", "resource_ref": "pool:host"}

    @staticmethod
    def level(slots, index, percent_used, at, window="five_hour", resets=None):
        config = slots.pool["accounts"][index]["configurationDirectory"]
        pooler.record_usage(slots.pool, None, [{"window": window, "status": "allowed",
                                                "utilization": percent_used / 100,
                                                "resetsAt": resets or at + 3 * 3600}], now=at, directory=config)

    def test_sessions_spread_above_the_floor_then_spend_the_reserve_most_headroom_first(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory)
            now = int(time.time())
            lease = lambda key, at, **extra: pooler.lease(slots.pool, key=key, now=at, **extra)
            # Headroom 50%, 30% and 15%: a new session takes the most headroom.
            for index, used in enumerate((50, 70, 85)):
                self.level(slots, index, used, now)
            self.assertEqual(lease("body:new", now)["slot"], "ai001")
            # A session pinned above the floor stays: no move for headroom alone.
            with pooler.Transaction(slots.pool) as db:
                db.execute("INSERT INTO leases VALUES('body:s2','1@example.invalid',?)", (now,))
                db.execute("INSERT INTO leases VALUES('body:s3','2@example.invalid',?)", (now,))
            self.assertEqual(lease("body:s2", now), {"slot": "ai002", "configurationDirectory":
                             slots.pool["accounts"][1]["configurationDirectory"], "moved": False,
                             "account": pooler.account_id(slots.pool["accounts"][1]["email"])})
            # A session on a slot below the floor moves at its next request to a slot above it.
            moved = lease("body:s3", now)
            self.assertEqual((moved["slot"], moved["moved"], moved["move"]), ("ai001", True, "floor"))
            # ai002 drops to 19%: its session floats to the slot above the floor.
            self.level(slots, 1, 81, now + 120)
            moved = lease("body:s2", now + 120)
            self.assertEqual((moved["slot"], moved["move"]), ("ai001", "floor"))
            report = pooler.report(slots.pool, now=now + 120)
            self.assertEqual(report["floor"], {"percent": 20, "reserve": False, "aboveFloor": ["ai001"]})
            # Every slot at or below the floor: the reserve. One alert, journaled once.
            self.level(slots, 0, 82, now + 240)
            self.level(slots, 2, 84, now + 240)
            self.level(slots, 1, 90, now + 240)
            with pooler.Transaction(slots.pool) as db:
                db.execute("UPDATE leases SET email='1@example.invalid' WHERE key='body:s2'")
            # 10% on ai002 against 18% on ai001: at least RESERVE_STEP more, so it moves.
            moved = lease("body:s2", now + 240)
            self.assertEqual((moved["slot"], moved["move"]), ("ai001", "reserve"))
            # 16% on ai003 against 18%: less than RESERVE_STEP, it stays (no flapping).
            with pooler.Transaction(slots.pool) as db:
                db.execute("UPDATE leases SET email='2@example.invalid' WHERE key='body:s3'")
            self.assertFalse(lease("body:s3", now + 240)["moved"])
            report = pooler.report(slots.pool, now=now + 240)
            self.assertEqual((report["floor"]["reserve"], report["floor"]["aboveFloor"]), (True, []))
            self.assertIn({"key": "pool", "tier": "reserve", "since": now + 240}, report["openBreakerAlerts"])
            # A window reset lifts ai003 above the floor: the reserve ends and the alert resolves.
            self.level(slots, 2, 10, now + 360)
            kinds = [e["kind"] for e in pooler.report(slots.pool, now=now + 360)["recentJournal"]]
            self.assertEqual(kinds, ["floor", "floor", "reserve_entered", "reserve", "reserve_left"])
            records = pooler.breaker_alerts(slots.pool, **self.BINDING)
            reserve = [r for r in records if r["tier"] == "reserve"]
            self.assertEqual([(r["state"], r["reason"]) for r in reserve],
                             [("open", "all_slots_at_floor"), ("resolved", "slot_above_floor")])
            incident = reserve[0]["incident"]
            self.assertEqual((incident["severity"], incident["problem_code"], incident["phase"]),
                             ("error", "rate_limited", "claude-pool-reserve"))
            self.assertIn("ai001 18.0", incident["summary"])
            self.assertEqual(pooler.operation_key(incident["operation_id"]), "pool")
            journal = pooler.report(slots.pool, now=now + 360)["recentJournal"]
            self.assertEqual(journal[0]["origin"], "ai003")
            self.assertEqual((journal[0]["target"], journal[0]["originHeadroom"]), ("ai001", 15.0))
            self.assertNotIn("example.invalid", json.dumps(journal))

    def test_the_burn_projection_counts_the_running_subagents_of_the_session(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            now = int(time.time())
            reset = now + 3 * 3600
            # ai001 burns 1.5 points a minute and has 30% left; ai002 is barely used.
            self.level(slots, 1, 10, now - 600, resets=reset)
            for minutes, used in ((-10, 55), (-5, 62.5), (0, 70)):
                self.level(slots, 0, used, now + minutes * 60, resets=reset)
            # The proxy observes every request; samples within a minute do not crowd out the rate.
            for second in range(1, 30):
                self.level(slots, 0, 70, now + second, resets=reset)
            with pooler.closing(pooler.database(slots.pool)) as db:
                self.assertAlmostEqual(pooler.burn(db, "0@example.invalid", now + 30), .015)
                # 30 - 1.5 * 5 minutes = 22.5 without subagents; ten subagents double the projection.
                self.assertAlmostEqual(pooler.projected(db, "0@example.invalid", now + 30, 5), 22.5)
                self.assertAlmostEqual(pooler.projected(db, "0@example.invalid", now + 30, 5, agents=10), 15)
            with pooler.Transaction(slots.pool) as db:
                db.execute("INSERT INTO leases VALUES('body:s1','0@example.invalid',?)", (now,))
            lease = lambda agents: pooler.lease(slots.pool, key="body:s1", now=now + 30, agents=agents)
            self.assertEqual(lease(0)["slot"], "ai001")
            moved = lease(10)
            self.assertEqual((moved["slot"], moved["move"]), ("ai002", "floor"))
            entry = pooler.report(slots.pool, now=now + 30)["recentJournal"][-1]
            self.assertEqual((entry["agents"], entry["originHeadroom"]), (10, 15.0))

    def test_a_valid_loop_floats_below_the_floor(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            now = int(time.time())
            key = "body:goal-loop"
            pooler.breaker_observe(slots.pool, key=key, kind="human", fingerprint="h", now=now)
            first = pooler.lease(slots.pool, key=key, now=now, guard=True)
            for index in range(10):
                pooler.breaker_observe(slots.pool, key=key, kind="continuation", fingerprint=f"c{index}", now=now)
            pooler.loop_verdict(slots.pool, key=key, verdict="valid", decision="decider_progress", now=now)
            self.level(slots, 0 if first["slot"] == "ai001" else 1, 95, now)
            # A progressing loop floats to the seat above the floor before its own runs out.
            self.assertEqual(pooler.lease(slots.pool, key=key, now=now, guard=True)["move"], "floor")

    def test_an_automatic_session_rides_its_own_seat_below_the_floor(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            now = int(time.time())
            key = "body:runaway"
            pooler.breaker_observe(slots.pool, key=key, kind="human", fingerprint="h", now=now)
            first = pooler.lease(slots.pool, key=key, now=now, guard=True)
            for index in range(3):
                pooler.breaker_observe(slots.pool, key=key, kind="continuation", fingerprint=f"c{index}", now=now)
            pooler.loop_verdict(slots.pool, key=key, verdict="stuck", decision="goal_repeating", now=now)
            index = 0 if first["slot"] == "ai001" else 1
            self.level(slots, index, 95, now)
            # Below the floor, but stuck: the breaker keeps it on its seat, with no refusal.
            kept = pooler.lease(slots.pool, key=key, now=now, guard=True)
            self.assertEqual((kept["slot"], kept["moved"]), (first["slot"], False))
            # A human message lets it float again.
            pooler.breaker_observe(slots.pool, key=key, kind="human", fingerprint="h2", now=now)
            self.assertEqual(pooler.lease(slots.pool, key=key, now=now, guard=True)["move"], "floor")

    def test_fresh_console_sessions_skip_a_slot_at_the_floor(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            now = int(time.time())
            self.level(slots, 0, 81, now)
            self.level(slots, 1, 60, now)
            self.assertEqual(slots.select(str(uuid4()), now=now)["slot"], "ai002")
            with pooler.closing(pooler.database(slots.pool)) as db:
                self.assertEqual(pooler.proactive_threshold(db, "0@example.invalid", now), pooler.FLOAT_FLOOR)

    def test_a_pinned_console_session_is_adopted_by_a_seat_proxied_body_directory(self):
        with tempfile.TemporaryDirectory() as directory:
            slots = FakeSlots(directory, count=2)
            native = str(uuid4())
            first = slots.select(native)
            index = 0 if first["slot"] == "ai001" else 1
            _, transcript, session_dir = slots.transcript(index, native)
            private_write(transcript, b'{"turn":1}\n')
            private_write(session_dir / "subagents" / "agent-a.jsonl", b'{"agent":1}\n')
            body = Path(directory) / "body" / "config"
            body.mkdir(parents=True, mode=0o700)
            os.chmod(body.parent, 0o700)
            adopt = lambda: pooler.adopt_proxy(slots.pool, body_config=str(body), workspace=slots.workspace,
                                               native=native)
            adopted = adopt()
            self.assertEqual((adopted["adopted"], adopted["slot"]), (True, first["slot"]))
            _, copied, copied_dir = pooler.transcript_paths(body, slots.workspace, native)
            self.assertEqual(copied.read_bytes(), b'{"turn":1}\n')
            self.assertTrue((copied_dir / "subagents" / "agent-a.jsonl").is_file())
            self.assertTrue(transcript.is_file())  # the slot keeps its copy
            # The session grew in the slot: adopting again extends the body's prefix.
            private_write(transcript, b'{"turn":1}\n{"turn":2}\n')
            self.assertTrue(adopt()["adopted"])
            # A diverged body copy is never overwritten.
            private_write(copied, b'{"turn":"other"}\n{"turn":2}\n{"turn":3}\n')
            self.assertEqual(adopt()["reason"], "history_conflict")
            # A slot directory or one holding a login is not a body directory.
            with self.assertRaises(ValueError):
                pooler.adopt_proxy(slots.pool, body_config=slots.pool["accounts"][1]["configurationDirectory"],
                                   workspace=slots.workspace, native=native)
            private_write(body / ".credentials.json", b"{}")
            with self.assertRaises(ValueError):
                adopt()
            kinds = [e["kind"] for e in pooler.report(slots.pool)["recentJournal"]]
            self.assertEqual(kinds, ["adopted_by_proxy", "adopted_by_proxy"])


class AccountOwnerTest(unittest.TestCase):
    """A resumed console session runs on the slot of its transcript's latest
    `session-owner`, so Claude Code's account-owner dialog never appears."""

    def owned(self, owner=0, pinned=2, count=3, transcript=None):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        slots = FakeSlots(directory.name, count=count)
        self.logins = [str(uuid4()) for _ in range(count)]
        for index, login in enumerate(self.logins):
            self.identity(slots, index, login)
        native = str(uuid4())
        self.pin(slots, native, pinned)
        self.emails = [account["email"] for account in slots.pool["accounts"]]
        login = self.logins[owner] if isinstance(owner, int) else owner
        private_write(slots.transcript(pinned, native)[1],
                      transcript if transcript is not None else self.history(native, login))
        return slots, native

    @staticmethod
    def history(native, login, *uuids):
        owner = {"type": "session-owner", "accountUuid": login, "organizationUuid": "org", "via": "login",
                 "sessionId": native}
        rows = [owner] + [{"type": kind, "uuid": uuid, "sessionId": native}
                          for kind, uuid in zip(("user", "assistant") * 8, uuids or ("u1", "a1"))] + [owner]
        return "".join(json.dumps(row) + "\n" for row in rows).encode()

    @staticmethod
    def identity(slots, index, login):
        config = Path(slots.pool["accounts"][index]["configurationDirectory"])
        private_write(config / ".claude.json", json.dumps({"oauthAccount": {
            "accountUuid": login, "emailAddress": f"{index}@example.invalid"}}).encode())

    @staticmethod
    def pin(slots, native, index):
        account = slots.pool["accounts"][index]
        with pooler.closing(pooler.database(slots.pool)) as db:
            db.execute("INSERT OR REPLACE INTO pins VALUES(?,?,?,?)",
                       (native, account["email"], account["configurationDirectory"], "/claude"))

    @staticmethod
    def limit(slots, email, resets):
        with pooler.closing(pooler.database(slots.pool)) as db:
            db.execute("INSERT OR REPLACE INTO limits VALUES(?,?)", (email, resets))

    @staticmethod
    def journal(slots, kind):
        with pooler.closing(pooler.database(slots.pool)) as db:
            return [(origin, target, json.loads(detail)) for origin, target, detail in db.execute(
                "SELECT origin,target,detail FROM journal WHERE kind=? ORDER BY id", (kind,))]

    @staticmethod
    def pinned(slots, native):
        with pooler.closing(pooler.database(slots.pool)) as db:
            return db.execute("SELECT email FROM pins WHERE native=?", (native,)).fetchone()[0]

    def test_a_session_on_another_slot_moves_to_its_owner_by_the_verified_export(self):
        slots, native = self.owned(owner=0, pinned=2)
        # The owner's slot holds an old copy that diverged: kept aside, never resumed.
        _, stale, _ = slots.transcript(0, native)
        private_write(stale, b'{"type":"user","uuid":"u0"}\n')
        hours_ago = time.time() - 3 * 3600
        os.utime(stale, (hours_ago, hours_ago))
        offer = slots.select(native, resumed=True, scope="a" * 64)
        self.assertEqual(offer["reason"], "claude_pool_owner_handoff")
        self.assertEqual((offer["handoff"]["from"]["slot"], offer["handoff"]["to"]["slot"],
                          offer["handoff"]["reason"]), ("ai003", "ai001", "owner"))
        moved = pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                                origin=self.emails[2], target=self.emails[0], reason="owner",
                                console_scopes=("p" * 64, "a" * 64), authenticate=slots.authenticate,
                                writerGone=True)
        self.assertEqual((moved["slot"], moved["handedOff"]), ("ai001", True))
        self.assertEqual(stale.read_bytes(), slots.transcript(2, native)[1].read_bytes())
        aside, = stale.parent.glob(f"{native}.jsonl.diverged-*")
        self.assertEqual(aside.read_bytes(), b'{"type":"user","uuid":"u0"}\n')
        with pooler.closing(pooler.database(slots.pool)) as db:
            self.assertEqual(db.execute("SELECT origin,target,reason FROM transitions WHERE native=?",
                                        (native,)).fetchall(), [("ai003", "ai001", "owner")])
        # On its owner's slot it stays: no dialog, no further move.
        self.assertEqual(slots.select(native, resumed=True)["slot"], "ai001")
        self.assertEqual([(o, t) for o, t, _ in self.journal(slots, "owner_move_offer")], [("ai003", "ai001")])

    def test_its_owners_limited_slot_is_waited_for_never_another(self):
        reset = int(time.time()) + 600
        slots, native = self.owned(owner=0, pinned=2)
        self.limit(slots, self.emails[0], reset)
        self.assertEqual(slots.select(native, resumed=True, scope="a" * 64),
                         {"reason": "claude_owner_subscription_unavailable", "slot": "ai001", "resetsAt": reset})
        self.assertEqual(self.pinned(slots, native), self.emails[2])
        # Pinned to its owner's slot, limited, with another slot free: the same wait.
        slots, native = self.owned(owner=0, pinned=0)
        self.limit(slots, self.emails[0], reset)
        self.assertEqual(slots.select(native, resumed=True, scope="a" * 64),
                         {"reason": "claude_owner_subscription_unavailable", "slot": "ai001", "resetsAt": reset})
        # Logged out: a wait with no reset to name.
        self.limit(slots, self.emails[0], 0)
        slots.logged_out.add(self.emails[0])
        self.assertEqual(slots.select(native, resumed=True),
                         {"reason": "claude_owner_subscription_unavailable", "slot": "ai001"})
        self.assertEqual(self.pinned(slots, native), self.emails[0])

    def test_every_selection_rule_defers_to_the_owner(self):
        # A quota move the broker would rank elsewhere goes to the owner instead.
        slots, native = self.owned(owner=0, pinned=2)
        self.limit(slots, self.emails[2], int(time.time()) + 600)
        roomy = lambda db, email, now: .9 if email == self.emails[1] else .5
        with patch.object(pooler, "headroom", roomy):
            offer = slots.select(native, resumed=True, scope="a" * 64)
        self.assertEqual((offer["handoff"]["to"]["slot"], offer["handoff"]["reason"]), ("ai001", "owner"))
        # Without an owner record the same selection is today's quota decision.
        slots, plain = self.owned(owner=0, pinned=2, transcript=b'{"type":"user","uuid":"u1"}\n')
        self.limit(slots, self.emails[2], int(time.time()) + 600)
        with patch.object(pooler, "headroom", roomy):
            offer = slots.select(plain, resumed=True, scope="a" * 64)
        self.assertEqual((offer["handoff"]["to"]["slot"], offer["decision"]["action"]), ("ai002", "transfer"))

        # An early (headroom) move never leaves the owner's slot.
        for transcript, expected in ((None, "ai001"), (b'{"type":"user","uuid":"u1"}\n', "claude_pool_headroom_handoff")):
            slots, native = self.owned(owner=0, pinned=0, transcript=transcript)
            slots.pool["proactiveMoves"] = True
            low = lambda db, email, now: .05 if email == self.emails[0] else .9
            with patch.object(pooler, "headroom", low):
                chosen = slots.select(native, resumed=True, scope="a" * 64)
            self.assertEqual(chosen.get("slot", chosen.get("reason")), expected)

        # At commit, a console move to a slot that is not the owner's is refused.
        slots, native = self.owned(owner=0, pinned=2)
        refused = pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                                  origin=self.emails[2], target=self.emails[1], console_scopes=("p" * 64, "a" * 64),
                                  authenticate=slots.authenticate)
        self.assertEqual(refused, {"reason": "console_account_owner_dialog", "owner": "owner"})
        self.assertEqual(self.pinned(slots, native), self.emails[2])
        # Agent SDK sessions show no dialog: the rule is not theirs.
        self.limit(slots, self.emails[2], int(time.time()) + 600)
        with patch.object(pooler, "headroom", roomy):
            offer = slots.select(native, resumed=True, sdk=True)
        self.assertEqual(offer["handoff"]["to"]["slot"], "ai002")

    # Review round 3: one gate decides whether any move may commit.

    def test_a_known_owner_whose_move_is_not_allowed_holds_and_never_runs_elsewhere(self):
        slots, native = self.owned(owner=0, pinned=2)
        slots.pool["failover"] = False
        self.assertEqual(slots.select(native, resumed=True),
                         {"reason": "claude_owner_move_unavailable", "slot": "ai001", "why": "failover_off"})
        slots.pool["failover"] = True
        self.assertEqual(slots.select(native, resumed=True, allowHandoff=False),
                         {"reason": "claude_owner_move_unavailable", "slot": "ai001", "why": "move_not_allowed_now"})
        self.assertEqual(self.pinned(slots, native), self.emails[2])
        self.assertEqual([w["why"] for _, _, w in self.journal(slots, "owner_move_held")], ["failover_off"],
                         "at most hourly")

    def gate_case(self, kind, broken):
        """A session pinned to ai003, moving to ai001 by KIND, with one gate
        (or none) BROKEN. Returns the commit's result and the pin after it."""
        owner = 1 if broken == "owner" else 0
        slots, native = self.owned(owner=owner, pinned=2)
        source = slots.transcript(2, native)[1]
        extra = {"reason": kind, "console_scopes": ("p" * 64, "a" * 64),
                 "writerGone": None if broken == "writer" else True}
        if kind == "headroom":
            slots.pool["proactiveMoves"] = True
        if broken == "history":
            source.unlink()
        if broken == "target":
            self.limit(slots, self.emails[0], int(time.time()) + 600)
        room = lambda db, email, now: .05 if email == self.emails[2] else .9
        with patch.object(pooler, "headroom", room):
            result = pooler.hand_off(slots.pool, home=slots.home, workspace=slots.workspace, native=native,
                                     origin=self.emails[2], target=self.emails[0],
                                     authenticate=slots.authenticate, **extra)
        return result, self.pinned(slots, native)

    def test_each_gate_failing_alone_refuses_every_kind_of_move(self):
        expected = {"owner": "console_account_owner_dialog", "writer": "console_stop_unconfirmed",
                    "target": "claude_pinned_subscription_unavailable"}
        for kind in ("quota", "expired", "auth", "headroom", "owner"):
            with self.subTest(kind=kind, broken=None):
                result, pin = self.gate_case(kind, None)
                self.assertEqual((result.get("slot"), result.get("handedOff"), pin), ("ai001", True, self.emails[0]))
            for broken in ("owner", "history", "writer", "target"):
                with self.subTest(kind=kind, broken=broken):
                    result, pin = self.gate_case(kind, broken)
                    reason = expected.get(broken, "claude_continuation_history_unverified")
                    self.assertEqual(result["reason"], reason)
                    self.assertEqual(pin, self.emails[2], "the pin stays")

    def test_an_undated_refusal_of_the_owners_slot_is_checked_again_within_the_hour(self):
        slots, native = self.owned(owner=0, pinned=2)
        now = int(time.time())
        pooler.record_usage(slots.pool, None, [{"window": "five_hour", "status": "rejected"}], now=now,
                            directory=slots.pool["accounts"][0]["configurationDirectory"])
        self.assertEqual(slots.select(native, resumed=True, now=now + 60),
                         {"reason": "claude_owner_subscription_unavailable", "slot": "ai001",
                          "recheckAt": now + pooler.UNDATED_REJECTION_SECONDS})
        # Eight days later with no new observation it no longer waits: the
        # owner's slot is offered again, with no model call to find out.
        offer = slots.select(native, resumed=True, now=now + 8 * 86400)
        self.assertEqual(offer["handoff"]["to"]["slot"], "ai001")

    def test_ordinary_selection_never_chooses_an_unusable_target(self):
        """Expired, past its drainingAt, or refused without a reset time: no
        new session and no move (quota or owner) chooses it, console or SDK."""
        now = int(time.time())
        def unusable(slots, cause):
            account = slots.pool["accounts"][0]
            if cause == "expired":
                account["expiresAt"] = now - 1
            elif cause == "draining":
                account["drainingAt"] = now - 1
            else:
                pooler.record_usage(slots.pool, None, [{"window": "five_hour", "status": "rejected"}], now=now,
                                    directory=account["configurationDirectory"])
        for sdk in (False, True):
            for cause in ("expired", "draining", "undated_refusal"):
                with self.subTest(sdk=sdk, cause=cause):
                    # A new session.
                    slots, _ = self.owned(owner=0, pinned=2, transcript=b'{"type":"user","uuid":"u1"}\n')
                    unusable(slots, cause)
                    fresh = slots.select(str(uuid4()), sdk=sdk, now=now + 60)
                    self.assertNotEqual(fresh.get("slot"), "ai001")
                    # A quota move away from a limited pin.
                    slots, native = self.owned(owner=0, pinned=2, transcript=b'{"type":"user","uuid":"u1"}\n')
                    unusable(slots, cause)
                    slots.pool["accounts"][1]["expiresAt"] = now - 1
                    self.limit(slots, self.emails[2], now + 600)
                    moved = slots.select(native, resumed=True, sdk=sdk, now=now + 60)
                    self.assertNotIn("handoff", moved)
                    self.assertEqual(moved["reason"], "claude_pinned_subscription_unavailable")
                    # An owner move (console): the owner's unusable slot is waited for.
                    if not sdk:
                        slots, native = self.owned(owner=0, pinned=2)
                        unusable(slots, cause)
                        self.assertEqual(slots.select(native, resumed=True, now=now + 60)["reason"],
                                         "claude_owner_subscription_unavailable")

    def test_an_unknown_owner_keeps_the_pin_and_nothing_moves(self):
        damaged = self.history(str(uuid4()), "x") + b'{"type":"session-owner","accountUuid":"ab\n'
        slots, native = self.owned(pinned=2, transcript=damaged)
        self.assertEqual(slots.select(native, resumed=True)["slot"], "ai003")
        self.assertEqual(self.journal(slots, "owner_unknown"),
                         [("ai003", None, {"kept": "pin", "why": "damaged_owner_record"})])
        # Limited: it waits on its pin; no slot is offered.
        reset = int(time.time()) + 600
        self.limit(slots, self.emails[2], reset)
        self.assertEqual(slots.select(native, resumed=True),
                         {"reason": "claude_pinned_subscription_unavailable", "resetsAt": reset})
        self.assertNotIn("handoff", slots.select(native, resumed=True, scope="a" * 64))
        self.assertEqual(len(self.journal(slots, "owner_unknown")), 1, "at most hourly")
        # A record without its login is damaged too.
        slots, native = self.owned(pinned=2, transcript=b'{"type":"session-owner","via":"login"}\n')
        self.assertEqual(slots.select(native, resumed=True)["slot"], "ai003")
        # No slot matched, and one slot's login cannot be read: it may be the owner's.
        slots, native = self.owned(owner=str(uuid4()), pinned=2)
        (Path(slots.pool["accounts"][1]["configurationDirectory"]) / ".claude.json").write_text("{")
        self.assertEqual(slots.select(native, resumed=True)["slot"], "ai003")
        self.assertEqual(self.journal(slots, "owner_unknown")[0][2]["why"], "slot_login_unreadable")
        if os.geteuid():
            slots, native = self.owned(owner=0, pinned=2)
            path = slots.transcript(2, native)[1]
            path.chmod(0)
            self.addCleanup(path.chmod, 0o600)
            self.assertEqual(pooler.latest_session_owner(path), {"unknown": "transcript_unreadable"})

    def test_an_owner_outside_the_pool_fails_at_once_with_its_exit(self):
        slots, native = self.owned(owner=str(uuid4()), pinned=2)
        self.assertEqual(slots.select(native, resumed=True),
                         {"reason": "console_account_owner_dialog", "owner": "outside_pool"})
        self.assertEqual([o for o, _, _ in self.journal(slots, "owner_outside_pool")], ["ai003"])
        # A fresh session is not resumed: no owner, today's selection.
        self.assertIn("slot", slots.select(str(uuid4())))

    def test_the_latest_owner_record_counts_and_quoted_words_do_not(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "t.jsonl"
            self.assertIsNone(pooler.latest_session_owner(path))
            private_write(path, b"")
            self.assertIsNone(pooler.latest_session_owner(path))
            rows = [{"type": "session-owner", "accountUuid": "first", "organizationUuid": "o"},
                    {"type": "session-owner", "accountUuid": "second", "organizationUuid": "o"},
                    {"type": "user", "uuid": "u", "message": {"content": json.dumps(
                        {"type": "session-owner", "accountUuid": "quoted"})}},
                    {"type": "assistant", "uuid": "a", "note": "session-owner"}]
            private_write(path, "".join(json.dumps(row) + "\n" for row in rows).encode())
            self.assertEqual(pooler.latest_session_owner(path), {"accountUuid": "second", "organizationUuid": "o"})
            private_write(path, b'{"type":"user","uuid":"u"}\n')
            self.assertIsNone(pooler.latest_session_owner(path))


if __name__ == "__main__":
    unittest.main()
