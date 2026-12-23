#!/usr/bin/env python3
"""Account-switch rehearsal: the broker's one quota decision, end to end.

Acceptance for the stability plan item "P1 - prove the account switch". Each
case drives the real pool broker (private SQLite state, real transcript
copies between slot directories) through the real console worker's
`pooled_account`, with a synthetic console screen and fake logins. No CLI,
no model and no real account is used.
"""
import importlib.util
import json
import os
from pathlib import Path
import sqlite3
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from uuid import uuid4

CONSOLE = Path(__file__).with_name("console-worker.py")
spec = importlib.util.spec_from_file_location("console_rehearsal", CONSOLE)
cw = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cw)
pool_module = cw.account_pool
SCOPE = "base-scope"
RULE = "─" * 20
IDLE = f"history\n{RULE}\n❯ \n{RULE}\n  ? for shortcuts"
CUT = "⚠ Usage limit reached · limit resets 2:50am"
COUNTDOWN = f"history\n{RULE}\n❯ \n{RULE}\n{CUT}\nContinuing automatically at 2:50am · Esc to cancel"
STOPPED = f"history\n{RULE}\n❯ \n{RULE}\n{CUT}"
# The newest usage-limit menu: an armed auto-resume is selected.
NEW_MENU = ["Stop", "Don’t continue automatically", "Wait here, then continue automatically shortly"]


def menu(labels, selected):
    lines = [("❯ " if index == selected else "  ") + f"{index + 1}. {label}" for index, label in enumerate(labels)]
    return ("  You've hit your limit\n\n  What do you want to do?\n\n" + "\n".join(lines)
            + "\n\n  Enter to confirm · Esc to cancel\n")


class Crash(BaseException):
    """A worker process dying at one transfer step."""


def private_write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    fd = os.open(path, os.O_CREAT | os.O_WRONLY | os.O_APPEND, 0o600)
    with os.fdopen(fd, "ab") as file:
        file.write(data)
    os.chmod(path, 0o600)


class Console:
    """The owned resident console of one topic, as its screen shows it."""

    def __init__(self, native, screen=IDLE):
        self.native, self.text, self.events, self.busy = native, screen, [], False
        self.on_key = lambda name: None

    def screen(self):
        return self.text

    def working(self):
        return self.busy

    def stop(self):
        self.events.append("stop")

    def stop_observed(self, native=None):
        self.stop()
        return True

    def key(self, name):
        self.events.append(name)
        self.on_key(name)

    def owned_server(self):
        return True

    def running_session(self):
        return self.native


class Rehearsal:
    """Seven slots on one host with fresh readings, one topic, one native session."""

    def __init__(self, root, count=7):
        self.root = Path(root)
        (self.root / "state").mkdir(mode=0o700)
        self.home = str(self.root / "home")
        self.workspace = str(self.root / "workspace")
        self.logged_out = set()
        accounts = []
        for index in range(count):
            config = self.root / f"ai00{index + 1}" / "config"
            config.mkdir(parents=True, mode=0o700)
            os.chmod(config.parent, 0o700)
            # A readable login ending in 30 days: no slot is near its login end (docs: Login end).
            private_write(config / ".credentials.json", json.dumps({"claudeAiOauth": {
                "expiresAt": (int(time.time()) + 8 * 3600) * 1000,
                "refreshTokenExpiresAt": (int(time.time()) + 30 * 86400) * 1000}}).encode())
            accounts.append({"slot": f"ai00{index + 1}", "email": f"{index}@example.invalid",
                             "configurationDirectory": str(config)})
        self.pool = {"stateDirectory": str(self.root / "state"), "binary": "/claude", "accounts": accounts,
                     "failover": True}
        self.native = str(uuid4())
        self.profile = {"home": self.home, "workspace": self.workspace, "binary": "/claude",
                        "subscriptionEmail": accounts[0]["email"],
                        "configurationDirectory": accounts[0]["configurationDirectory"]}
        self.now = int(time.time())
        # Every slot has a fresh reading; a lower slot number has more room.
        for index, account in enumerate(accounts):
            self.reading(account["slot"], "five_hour", .05 * (index + 1))

    def slot(self, name):
        return next(a for a in self.pool["accounts"] if a["slot"] == name)

    def reading(self, slot, window, utilization, status="allowed", resets=None):
        pool_module.record_usage(self.pool, None, [{
            "window": window, "utilization": utilization, "status": status,
            "resetsAt": resets or self.now + 3 * 3600}], directory=self.slot(slot)["configurationDirectory"])

    def authenticate(self, _binary, account, *_):
        return account["email"] not in self.logged_out

    def turn(self, console, prior, scope=SCOPE):
        select, hand_off, logins = pool_module.select_account, pool_module.hand_off, self.authenticate
        with patch.object(pool_module, "select_account",
                          lambda *args, **kwargs: select(*args, **kwargs, authenticate=logins)), \
                patch.object(pool_module, "hand_off",
                             lambda *args, **kwargs: hand_off(*args, **kwargs, authenticate=logins)):
            return cw.pooled_account(self.pool, self.profile, scope, prior, self.native, console)

    def completed(self, member, scope):
        """A completed pooled turn: the console worker records the scope Gateway accepted."""
        return pool_module.record_session_scope(self.pool, self.native, scope, member["email"],
                                                member["configurationDirectory"])

    def claude_update(self, binary):
        """Claude Code updated: a new versioned binary for the pool and the pinned session."""
        self.pool["binary"] = binary
        with pool_module.Transaction(self.pool) as db:
            db.execute("UPDATE pins SET binary=? WHERE native=?", (binary, self.native))

    def alerts(self):
        with pool_module.closing(pool_module.database(self.pool)) as db:
            return db.execute("SELECT tier,state,reason FROM breaker_alerts WHERE key=? ORDER BY id",
                              (self.native,)).fetchall()

    def open(self):
        """The first turn pins the session; the input and its refusal are in its transcript."""
        member, scope, moved = self.turn(Console(self.native), None)
        assert not moved and "reason" not in member, member
        self.member = member
        return {"sessionId": self.native, "scope": scope}

    def transcript(self, slot):
        return pool_module.transcript_paths(self.slot(slot)["configurationDirectory"], self.workspace, self.native)[1]

    def write(self, slot, *rows):
        private_write(self.transcript(slot), b"".join(json.dumps(row).encode() + b"\n" for row in rows))

    def user(self, input_id):
        return {"type": "user", "sessionId": self.native,
                "message": {"role": "user", "content": f"[Gateway original {input_id}]\nfixture"}}

    def work(self, text="worked"):
        return {"type": "assistant", "sessionId": self.native, "requestId": "req",
                "message": {"role": "assistant", "model": "claude-fixture", "content": [{"type": "text", "text": text}]}}

    def refusal(self, window, resets):
        return {"type": "assistant", "sessionId": self.native, "error": "rate_limit",
                "message": {"role": "assistant", "model": "<synthetic>", "content": [{"type": "text", "text": "limit"}]},
                "quotaLimits": {"status": "rejected", "rateLimitType": window, "resetsAt": resets}}

    def cut(self, slot, window="five_hour", work=False, input_id=None):
        """The pinned slot refuses: recorded from the transcript as the forwarder does."""
        resets = self.now + (3600 if window == "five_hour" else 4 * 86400)
        self.input_id = input_id or str(uuid4())
        rows = [self.user(self.input_id)] + ([self.work()] if work else []) + [self.refusal(window, resets)]
        self.write(slot, *rows)
        self.assert_true(pool_module.record_transcript_limit(
            self.pool, rows[-1], directory=self.slot(slot)["configurationDirectory"]))
        return resets

    @staticmethod
    def assert_true(value):
        assert value

    def state(self):
        with pool_module.closing(pool_module.database(self.pool)) as db:
            pin = db.execute("SELECT email FROM pins WHERE native=?", (self.native,)).fetchone()[0]
            transitions = db.execute("SELECT origin,target FROM transitions WHERE native=? ORDER BY id",
                                     (self.native,)).fetchall()
            decision = pool_module.latest_decision(db, self.native)
        slot = next(a["slot"] for a in self.pool["accounts"] if a["email"] == pin)
        transfers = [(t["origin"], t["target"], t["step"], t["detail"])
                     for t in pool_module.transfer_history(self.pool, self.native)]
        return SimpleNamespace(pin=slot, transitions=transitions, decision=decision, transfers=transfers)


class AccountSwitchRehearsal(unittest.TestCase):
    """Stability plan P1: one versioned quota decision owned by the pool broker."""

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.r = Rehearsal(self.directory.name)
        self.prior = self.r.open()
        self.assertEqual(self.r.member["slot"], "ai001")

    def tearDown(self):
        self.directory.cleanup()

    def assert_moved(self, member, scope, moved, target):
        self.assertTrue(moved, member)
        self.assertEqual(member["slot"], target)
        self.assertEqual(scope, cw.account_scope(SCOPE, member))

    def assert_same_thread(self, origin, target):
        """Same native session, the whole history, and the retained input exactly once."""
        source, copy = self.r.transcript(origin).read_bytes(), self.r.transcript(target).read_bytes()
        self.assertEqual(copy, source)
        self.assertEqual(copy.count(f"[Gateway original {self.r.input_id}]".encode()), 1)

    def test_five_hour_limit_moves_before_the_reset_with_the_same_thread_and_one_continuation(self):
        resets = self.r.cut("ai001")
        console = Console(self.r.native)
        member, scope, moved = self.r.turn(console, self.prior)
        self.assert_moved(member, scope, moved, "ai002")
        state = self.r.state()
        self.assertEqual(state.decision["schema"], "claude-pool-decision/v1")
        self.assertEqual((state.decision["action"], state.decision["target"], state.decision["verify"]),
                         ("transfer", "ai002", False))
        self.assertEqual(state.decision["pinnedState"], "limited")
        self.assertLess(time.time(), resets, "the move does not wait for the reset")
        self.assertEqual(state.transitions, [("ai001", "ai002")])
        self.assertEqual(state.transfers, [("ai001", "ai002", "committed", None)])
        self.assertEqual(console.events, ["stop"])
        self.assert_same_thread("ai001", "ai002")
        # A pre-work refusal: nothing worked after it, so Gateway's single
        # continuation of the retained input is the only one.
        self.assertFalse(cw.native_continued_after_quota(self.r.transcript("ai002"), self.r.native))
        # The next turn resumes there without another move.
        member, scope, moved = self.r.turn(Console(self.r.native), {"sessionId": self.r.native, "scope": scope})
        self.assertEqual((member["slot"], moved), ("ai002", False))
        state = self.r.state()
        self.assertEqual(state.transitions, [("ai001", "ai002")])
        self.assertEqual(state.transfers, [("ai001", "ai002", "resumed", None)])

    def test_weekly_limit_skips_a_candidate_whose_week_is_spent(self):
        self.r.reading("ai002", "seven_day", 1.0, status="rejected", resets=self.r.now + 3 * 86400)
        self.r.cut("ai001", window="seven_day")
        member, scope, moved = self.r.turn(Console(self.r.native), self.prior)
        self.assert_moved(member, scope, moved, "ai003")
        verdicts = {c["slot"]: c["verdict"] for c in self.r.state().decision["candidates"]}
        self.assertEqual((verdicts["ai002"], verdicts["ai003"]), ("limited", "viable"))

    def test_new_usage_menu_is_stopped_so_no_auto_resume_stays_armed(self):
        self.r.cut("ai001")
        console = Console(self.r.native, menu(NEW_MENU, 2))
        selected = {"index": 2}

        def press(name):
            if name in ("Up", "Down"):
                selected["index"] += -1 if name == "Up" else 1
                console.text = menu(NEW_MENU, selected["index"])
            elif name == "Enter":
                console.text = IDLE if selected["index"] == 1 else console.text
        console.on_key = press
        member, scope, moved = self.r.turn(console, self.prior)
        self.assert_moved(member, scope, moved, "ai002")
        self.assertEqual(console.events, ["Up", "Enter", "stop"])

    def test_armed_countdown_is_cancelled_once_before_the_move(self):
        self.r.cut("ai001")
        console = Console(self.r.native, COUNTDOWN)
        console.on_key = lambda name: setattr(console, "text", STOPPED) if name == "Escape" else None
        member, scope, moved = self.r.turn(console, self.prior)
        self.assert_moved(member, scope, moved, "ai002")
        self.assertEqual(console.events, ["Escape", "stop"])

    def test_countdown_with_background_work_keeps_the_writer_and_journals_the_refusal(self):
        self.r.cut("ai001")
        console = Console(self.r.native, COUNTDOWN + "\n2 background tasks")
        member, _, moved = self.r.turn(console, self.prior)
        self.assertEqual((member["reason"], moved), ("console_writer_busy", False))
        self.assertEqual(console.events, [])
        state = self.r.state()
        self.assertEqual((state.pin, state.transitions), ("ai001", []))
        self.assertEqual(state.transfers, [("ai001", "ai002", "refused", "console_writer_busy")])
        # Once the background work ends, the next turn moves.
        member, scope, moved = self.r.turn(Console(self.r.native), self.prior)
        self.assert_moved(member, scope, moved, "ai002")

    def test_invalid_candidate_is_skipped_for_the_next_authorized_slot(self):
        self.r.logged_out.add("1@example.invalid")
        self.r.cut("ai001")
        member, scope, moved = self.r.turn(Console(self.r.native), self.prior)
        self.assert_moved(member, scope, moved, "ai003")
        self.assertEqual(self.r.state().decision["candidates"][:2],
                         [{"slot": "ai002", "verdict": "invalid_login"}, {"slot": "ai003", "verdict": "viable"}])

    def test_unknown_reading_is_used_last_and_marked_for_verification(self):
        with pool_module.Transaction(self.r.pool) as db:
            db.execute("DELETE FROM usage WHERE email=?", (self.r.slot("ai007")["email"],))
        self.r.cut("ai001")
        # ai007 now ranks with full (unknown) headroom, yet a verified slot wins.
        self.assertEqual(self.r.turn(Console(self.r.native), self.prior)[0]["slot"], "ai002")
        self.tearDown()
        self.setUp()
        with pool_module.Transaction(self.r.pool) as db:
            db.execute("DELETE FROM usage WHERE email=?", (self.r.slot("ai007")["email"],))
        # The ranking, not the pool's brake (which holds automatic moves here).
        self.r.pool["breaker"] = {"depletedAccounts": 7}
        for slot in ("ai002", "ai003", "ai004", "ai005", "ai006"):
            self.r.reading(slot, "five_hour", 1.0, status="rejected")
        self.r.cut("ai001")
        member, scope, moved = self.r.turn(Console(self.r.native), self.prior)
        self.assert_moved(member, scope, moved, "ai007")
        decision = self.r.state().decision
        self.assertTrue(decision["verify"])
        self.assertEqual(decision["candidates"][0], {"slot": "ai007", "verdict": "unverified"})

    def test_last_free_slot_is_used_then_the_decision_waits_for_the_earliest_reset(self):
        # The ranking, not the pool's brake (which holds automatic moves here).
        self.r.pool["breaker"] = {"depletedAccounts": 7}
        for slot in ("ai002", "ai003", "ai004", "ai005", "ai006"):
            self.r.reading(slot, "five_hour", 1.0, status="rejected", resets=self.r.now + 7200)
        self.r.cut("ai001")
        member, scope, moved = self.r.turn(Console(self.r.native), self.prior)
        self.assert_moved(member, scope, moved, "ai007")
        prior = {"sessionId": self.r.native, "scope": scope}
        self.r.cut("ai007")
        member, _, moved = self.r.turn(Console(self.r.native), prior)
        self.assertFalse(moved)
        self.assertEqual(member["reason"], "claude_pinned_subscription_unavailable")
        decision = self.r.state().decision
        self.assertEqual(decision["action"], "wait")
        self.assertEqual(decision["resetsAt"], self.r.now + 3600)
        self.assertEqual(member["resetsAt"], self.r.now + 3600)
        self.assertEqual({c["verdict"] for c in decision["candidates"]}, {"limited"})
        self.assertEqual(len(self.r.state().transitions), 1)

    def test_a_move_after_a_profile_and_claude_update_proves_the_scope_of_the_last_completed_turn(self):
        # A pooled turn completed on ai001 under Gateway's scope.
        self.assertTrue(self.r.completed(self.r.member, self.prior["scope"]))
        # Then the owner's profile changed and Claude Code updated.
        changed = "profile-after-edit"
        self.r.claude_update("/claude/versions/2.1.346")
        self.assertNotEqual(self.prior["scope"], cw.account_scope(changed, {**self.r.member,
                                                                           "binary": "/claude/versions/2.1.346"}))
        self.r.cut("ai001")
        member, scope, moved = self.r.turn(Console(self.r.native), self.prior, scope=changed)
        self.assert_moved_under(member, scope, moved, "ai002", changed)
        # The record belonged to ai001 before the move: it proves nothing now.
        self.assertIsNone(pool_module.scope_proof(self.r.pool, self.r.native, self.prior["scope"], member))
        # The next completed turn on ai002 is recorded; another edit and update later, it moves again.
        self.assertTrue(self.r.completed(member, scope))
        self.r.claude_update("/claude/versions/2.1.400")
        self.r.cut("ai002")
        member, _, moved = self.r.turn(Console(self.r.native), {"sessionId": self.r.native, "scope": scope},
                                       scope="profile-after-second-edit")
        self.assertEqual((member.get("slot"), moved), ("ai003", True))
        self.assertEqual(self.r.state().transitions, [("ai001", "ai002"), ("ai002", "ai003")])

    def test_without_a_recorded_scope_the_move_is_refused_after_a_profile_change(self):
        self.r.claude_update("/claude/versions/2.1.346")
        self.r.cut("ai001")
        member, _, moved = self.r.turn(Console(self.r.native), self.prior, scope="profile-after-edit")
        self.assertEqual((member["reason"], moved), ("claude_pinned_subscription_scope_unavailable", False))
        self.assertEqual(self.r.state().transitions, [])

    def test_a_legacy_record_proves_from_the_profile_scope_and_binary_its_last_move_stored(self):
        self.r.cut("ai001")
        member, scope, moved = self.r.turn(Console(self.r.native), self.prior)
        self.assert_moved(member, scope, moved, "ai002")
        # A record written before scopes were persisted: only console_handoffs exists.
        with pool_module.Transaction(self.r.pool) as db:
            db.execute("DELETE FROM session_scopes")
        self.r.claude_update("/claude/versions/2.1.346")
        changed = "profile-after-edit"
        self.assertFalse(cw.matches_previous_handoff(self.r.pool, self.r.profile, changed, self.r.native,
                                                     {**member, "binary": "/claude/versions/2.1.346"}, scope))
        self.assertEqual(pool_module.scope_proof(self.r.pool, self.r.native, scope, member), "handoff")
        self.r.cut("ai002")
        member, moved_scope, moved = self.r.turn(Console(self.r.native), {"sessionId": self.r.native,
                                                                          "scope": scope}, scope=changed)
        self.assert_moved_under(member, moved_scope, moved, "ai003", changed)

    def test_a_move_blocked_by_a_busy_console_past_the_bound_alerts_once_and_resolves_when_it_moves(self):
        self.r.cut("ai001")
        console = Console(self.r.native)
        with patch.object(cw, "background_work", lambda screen: True):
            member, _, moved = self.r.turn(console, self.prior)
            self.assertEqual((member["reason"], moved), ("console_not_idle", False))
            self.assertEqual(console.events, [])
            self.assertEqual(self.r.alerts(), [], "a short wait is not alerted")
            # The background shell is still running past the bound.
            with pool_module.Transaction(self.r.pool) as db:
                db.execute("UPDATE move_blocks SET since=since-? WHERE native=?",
                           (pool_module.MOVE_BLOCK_ALERT_SECONDS + 1, self.r.native))
            for _ in range(2):
                member, _, moved = self.r.turn(Console(self.r.native), self.prior)
                self.assertEqual((member["reason"], moved), ("console_not_idle", False))
        self.assertEqual(self.r.alerts(), [("blocked", "open", "move_console_not_idle")])
        records = [r for r in pool_module.breaker_alerts(self.r.pool, producer_id="producer",
                                                          receiving_scope="scope", resource_ref="ref")
                   if r["key"] == self.r.native]
        self.assertEqual(len(records), 1)
        record = records[0]
        self.assertEqual(record["incident"]["severity"], "error")
        self.assertEqual(record["detail"]["blockedReason"], "console_not_idle")
        self.assertIn("needs a seat move", record["incident"]["summary"])
        # Once the shell ends, the move commits and the alert resolves.
        member, scope, moved = self.r.turn(Console(self.r.native), self.prior)
        self.assert_moved(member, scope, moved, "ai002")
        self.assertEqual(self.r.alerts()[-1], ("blocked", "resolved", "moved"))

    def assert_moved_under(self, member, scope, moved, target, profile_scope):
        self.assertTrue(moved, member)
        self.assertEqual(member["slot"], target)
        self.assertEqual(scope, cw.account_scope(profile_scope, member))

    def recover(self, crashed_at):
        """After the crash, the next turn completes exactly one move."""
        state = self.r.state()
        self.assertEqual((state.pin, state.transitions), ("ai001", []), crashed_at)
        self.assertEqual(state.transfers, [("ai001", "ai002", crashed_at, None)])
        console = Console(self.r.native)
        member, scope, moved = self.r.turn(console, self.prior)
        self.assert_moved(member, scope, moved, "ai002")
        state = self.r.state()
        self.assertEqual(state.transitions, [("ai001", "ai002")])
        self.assertEqual(state.transfers, [("ai001", "ai002", "committed", None),
                                           ("ai001", "ai002", "interrupted", crashed_at)])
        self.assert_same_thread("ai001", "ai002")
        return scope

    def test_crash_after_the_decision_is_journaled_before_the_writer_retires(self):
        self.r.cut("ai001")
        console = Console(self.r.native)
        console.stop = lambda: (_ for _ in ()).throw(Crash())
        with self.assertRaises(Crash):
            self.r.turn(console, self.prior)
        self.recover("decided")

    def test_crash_after_the_writer_retired_before_the_copy(self):
        self.r.cut("ai001")
        with patch.object(pool_module, "hand_off", side_effect=Crash()), self.assertRaises(Crash):
            self.r.turn(Console(self.r.native), self.prior)
        self.recover("writer_retired")

    def test_crash_during_the_history_copy_leaves_the_pin_and_origin_intact(self):
        self.r.cut("ai001")
        target = self.r.transcript("ai002")

        def torn(source, destination):
            # The process dies mid-write: a partial temporary file stays behind.
            private_write(destination.parent / ".pool-crash", Path(source).read_bytes()[:7])
            raise Crash()
        with patch.object(pool_module, "copy_private", torn), self.assertRaises(Crash):
            self.r.turn(Console(self.r.native), self.prior)
        self.assertFalse(target.exists())
        self.recover("writer_retired")

    def test_crash_after_the_commit_before_the_console_restarts(self):
        self.r.cut("ai001")
        # The move commits; the worker dies before Gateway learns the new scope.
        self.assertTrue(self.r.turn(Console(self.r.native), self.prior)[2])
        member, scope, moved = self.r.turn(Console(self.r.native), self.prior)
        self.assertEqual((member["slot"], member.get("previousScope"), moved), ("ai002", self.prior["scope"], True))
        state = self.r.state()
        self.assertEqual(state.transitions, [("ai001", "ai002")])
        self.assertEqual(state.transfers, [("ai001", "ai002", "resumed", None)])
        # After the restart on the new slot, the recorded scope continues there.
        member, _, moved = self.r.turn(Console(self.r.native), {"sessionId": self.r.native, "scope": scope})
        self.assertEqual((member["slot"], moved), ("ai002", False))
        self.assert_same_thread("ai001", "ai002")

    def test_a_stale_decision_cannot_commit(self):
        self.r.cut("ai001")
        offered = {}
        real = pool_module.begin_transfer

        def newer_decision(pool, **kwargs):
            offered.update(kwargs)
            pool_module.decision(pool, native=self.r.native, home=self.r.home, workspace=self.r.workspace,
                                 original=self.r.profile, authenticate=self.r.authenticate)
            return real(pool, **kwargs)
        with patch.object(pool_module, "begin_transfer", newer_decision):
            member, _, moved = self.r.turn(Console(self.r.native), self.prior)
        self.assertEqual((member["reason"], moved), ("claude_pool_decision_changed", False))
        self.assertEqual(self.r.state().pin, "ai001")
        # The superseded revision cannot commit directly either.
        self.assertEqual(pool_module.hand_off(
            self.r.pool, home=self.r.home, workspace=self.r.workspace, native=self.r.native,
            origin=self.r.slot("ai001")["email"], target=self.r.slot("ai002")["email"],
            authenticate=self.r.authenticate, decision=offered["decision"]),
            {"reason": "claude_pool_decision_changed"})
        self.assertEqual(self.r.state().transitions, [])

    def test_pre_work_refusal_resumes_while_an_accepted_effect_is_never_replayed(self):
        # Accepted effect: the input reached the session and worked before the cut.
        self.r.cut("ai001", work=True)
        accepted = self.r.input_id
        member, scope, moved = self.r.turn(Console(self.r.native), self.prior)
        self.assert_moved(member, scope, moved, "ai002")
        target = self.r.transcript("ai002")
        # The evidence moved with the session: a replay of the accepted input
        # is recognized, while the next original is new to the session.
        self.assertTrue(cw.native_received_input(target, accepted))
        self.assertFalse(cw.native_received_input(target, str(uuid4())))
        self.assertIn(b"worked", target.read_bytes())
        # The console continued natively after the cut on the new slot.
        self.r.write("ai002", self.r.work("continued natively"))
        self.assertTrue(cw.native_continued_after_quota(target, self.r.native))
        # The next original is accepted on the same session without another move.
        member, _, moved = self.r.turn(Console(self.r.native), {"sessionId": self.r.native, "scope": scope})
        self.assertEqual((member["slot"], moved), ("ai002", False))
        self.assertEqual(len(self.r.state().transitions), 1)


if __name__ == "__main__":
    unittest.main()
