#!/usr/bin/env python3
"""login-swap.py on a synthetic pool with a fake Claude CLI. No real slot, login or network."""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import stat
import tempfile
import time
import unittest

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("login_swap", HERE / "login-swap.py")
swap = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(swap)

DAY = 86400000
FAKE = r'''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
cfg = Path(os.environ.get("CLAUDE_CONFIG_DIR", "/nonexistent"))
home = Path(os.environ["HOME"])
args = sys.argv[1:]
def creds():
    try:
        return json.loads((cfg / ".credentials.json").read_text())["claudeAiOauth"]
    except (OSError, ValueError, KeyError):
        return None
if args[:2] == ["auth", "status"]:
    c = creds()
    if c is None:
        print(json.dumps({"loggedIn": False})); sys.exit(1)
    acct = json.loads((cfg / "fake-account").read_text())
    print(json.dumps({"loggedIn": True, "authMethod": acct.get("method", "claude.ai"), "apiProvider": "firstParty",
                      "apiKeySource": None, "email": acct["email"], "subscriptionType": "max"}))
elif args[:2] == ["auth", "login"]:
    plan = json.loads((home / "fake-login.json").read_text())
    (cfg / "fake-account").write_text(json.dumps({"email": plan["email"], "method": plan.get("method", "claude.ai")}))
    path = cfg / ".credentials.json"
    path.write_text(json.dumps({"claudeAiOauth": {"accessToken": "sk-ant-oat01-" + plan["token"],
        "refreshToken": "sk-ant-ort01-" + plan["token"], "expiresAt": plan["end"] - 29 * 86400000,
        "refreshTokenExpiresAt": plan["end"], "scopes": ["user:inference"]}}))
    os.chmod(path, 0o600)
elif args[:1] == ["-p"]:
    with open(cfg / "probe.log", "a") as log:
        log.write("probe\n")
    c = creds()
    if c is None or "dead" in c["accessToken"] or (home / "fake-probe-fail").exists():
        sys.exit(1)
    print("ok")
else:
    sys.exit(2)
'''


def login_bytes(token, end):
    return json.dumps({"claudeAiOauth": {"accessToken": "sk-ant-oat01-" + token, "refreshToken": "sk-ant-ort01-" + token,
                                         "expiresAt": end - 29 * DAY, "refreshTokenExpiresAt": end,
                                         "scopes": ["user:inference"]}}).encode()


def put(path, raw):
    Path(path).write_bytes(raw)
    os.chmod(path, 0o600)


class Pool:
    """A pool of two slots, ai002 (unnamed, first) and ai003, under a temporary root."""

    def __init__(self, root):
        self.root = Path(root)
        self.home = self.root / "home"
        self.state = self.root / "state"
        for path in (self.home, self.state):
            path.mkdir(mode=0o700)
        self.binary = self.root / "claude"
        self.binary.write_text(FAKE)
        os.chmod(self.binary, 0o700)
        self.now = int(time.time() * 1000)
        self.dirs = {}
        accounts = []
        for name in ("ai002", "ai003"):
            config = self.root / f"login-{name}.Xy12" / "config"
            config.mkdir(parents=True, mode=0o700)
            os.chmod(config.parent, 0o700)
            put(config / ".credentials.json", login_bytes(f"OLD{name}", self.now + 4 * DAY))
            (config / "fake-account").write_text(json.dumps({"email": f"{name}@example.invalid"}))
            (config / ".claude.json").write_text('{"history": "kept"}')
            self.dirs[name] = config
            entry = {"email": f"{name}@example.invalid", "configurationDirectory": str(config)}
            if name == "ai003":
                entry["slot"] = "ai003"
            accounts.append(entry)
        self.file = self.root / "pool.json"
        put(self.file, json.dumps({"binary": str(self.binary), "stateDirectory": str(self.state),
                                   "accounts": accounts}).encode())

    def swap(self, name="ai002", **kw):
        return swap.Swap(str(self.file), name, home=str(self.home), lock_wait=kw.pop("lock_wait", 0.3), **kw)

    def sign_in(self, email="ai002@example.invalid", end_days=30, token="NEW", method="claude.ai"):
        (self.home / "fake-login.json").write_text(json.dumps(
            {"email": email, "end": self.now + end_days * DAY, "token": token, "method": method}))

    def slot_file(self, name="ai002"):
        return self.dirs[name] / ".credentials.json"

    def edit_pool(self, change):
        data = json.loads(self.file.read_text())
        change(data)
        put(self.file, json.dumps(data).encode())


class Cut(Exception):
    pass


def cut_at(step):
    def cut(name):
        if name == step:
            raise Cut(name)
    return cut


class LoginSwapTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.pool = Pool(self.temporary.name)
        self.old = self.pool.slot_file().read_bytes()

    def tearDown(self):
        self.temporary.cleanup()

    def staged(self, **sign):
        self.pool.sign_in(**sign)
        if (self.pool.swap().record() or {}).get("state") not in ("staged", "verified"):
            self.pool.swap().stage_login()
        return self.pool.swap().login()

    def assertPrivateOutput(self, value):
        text = json.dumps(value)
        for forbidden in ("example.invalid", self.temporary.name, "sk-ant", "login-ai", "Xy12"):
            self.assertNotIn(forbidden, text)

    def test_stage_awaits_then_verifies_without_touching_the_slot(self):
        first = self.pool.swap().stage_login()
        self.assertEqual((first["slot"], first["state"], first["login"]), ("slot-1", "staged", "awaiting"))
        result = self.staged()
        self.assertEqual(result["state"], "verified")
        self.assertEqual(result["stagedEnd"], swap.day(self.pool.now + 30 * DAY))
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)
        stage = self.pool.state / "login-swap" / "slot-1" / "stage"
        self.assertEqual(stat.S_IMODE(stage.stat().st_mode), 0o700)
        self.assertPrivateOutput(result)

    def test_stage_refuses_other_account_console_or_not_later(self):
        for sign, code in ((dict(email="ai003@example.invalid"), "other_account"),
                           (dict(method="console"), "not_first_party"),
                           (dict(end_days=3), "not_later")):
            with self.subTest(code=code):
                self.pool.swap().stage_login()
                with self.assertRaises(swap.Refused) as caught:
                    self.staged(**sign)
                self.assertEqual(caught.exception.code, code)
                self.pool.swap().revert()
                self.assertEqual(self.pool.slot_file().read_bytes(), self.old)

    def test_slot_by_directory_name_reports_pool_name(self):
        self.assertEqual(self.pool.swap("ai002").slot, "slot-1")
        self.assertEqual(self.pool.swap("login-ai003").slot, "ai003")
        with self.assertRaises(swap.Refused):
            self.pool.swap("ai009")

    def test_promote_replaces_only_the_login_file_and_proves_it(self):
        self.staged()
        result = self.pool.swap().promote()
        self.assertEqual(result["state"], "promoted")
        self.assertIn(b"NEW", self.pool.slot_file().read_bytes())
        self.assertEqual(stat.S_IMODE(self.pool.slot_file().stat().st_mode), 0o600)
        self.assertEqual((self.pool.dirs["ai002"] / ".claude.json").read_text(), '{"history": "kept"}')
        self.assertEqual((self.pool.state / "login-swap/slot-1/previous.json").read_bytes(), self.old)
        self.assertFalse((self.pool.state / "login-swap/slot-1/stage").exists())
        self.assertEqual((self.pool.dirs["ai002"] / "probe.log").read_text(), "probe\n")
        for name in swap.LOCKS:
            self.assertFalse((self.pool.dirs["ai002"] / name).exists())
        self.assertEqual(result["previousEnd"], swap.day(self.pool.now + 4 * DAY))
        self.assertPrivateOutput(result)
        self.assertEqual(self.pool.swap().promote()["state"], "promoted")

    def test_promote_finishes_after_a_cut_at_any_step(self):
        for step in ("locked", "backed_up", "replaced", "released", "cleaned"):
            with self.subTest(step=step):
                self.pool.swap().stage_login()
                self.staged()
                with self.assertRaises(Cut):
                    self.pool.swap(cut=cut_at(step)).promote()
                result = self.pool.swap().promote()
                self.assertEqual(result["state"], "promoted")
                self.assertIn(b"NEW", self.pool.slot_file().read_bytes())
                self.assertEqual((self.pool.state / "login-swap/slot-1/previous.json").read_bytes(), self.old)
                for name in swap.LOCKS:
                    self.assertFalse((self.pool.dirs["ai002"] / name).exists())
                self.pool.swap().revert()

    def test_promote_after_a_kill_holding_the_locks(self):
        self.staged()
        with self.assertRaises(Cut):
            self.pool.swap(cut=cut_at("backed_up")).promote()
        # As if killed: the locks stay, recorded with a process that is gone.
        swapper = self.pool.swap()
        record = swapper.record()
        record["locks"] = {"pid": 2 ** 22 + 7, "start": "1", "at": time.time(), "inodes": {}}
        for name in swap.LOCKS:
            os.mkdir(self.pool.dirs["ai002"] / name)
            record["locks"]["inodes"][name] = os.stat(self.pool.dirs["ai002"] / name).st_ino
        swapper.save(record)
        self.assertEqual(self.pool.swap().promote()["state"], "promoted")
        for name in swap.LOCKS:
            self.assertFalse((self.pool.dirs["ai002"] / name).exists())

    def test_a_held_claude_lock_is_waited_for_never_stolen(self):
        self.staged()
        held = self.pool.dirs["ai002"] / ".oauth_refresh.lock"
        os.mkdir(held)
        with self.assertRaises(swap.Refused) as caught:
            self.pool.swap().promote()
        self.assertEqual(caught.exception.code, "busy")
        self.assertTrue(held.is_dir())
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)
        os.rmdir(held)
        self.assertEqual(self.pool.swap().promote()["state"], "promoted")

    def test_a_write_under_the_lock_window_stops_the_swap(self):
        self.staged()
        refreshed = login_bytes("OLDai002-refreshed", self.pool.now + 4 * DAY)
        original = swap.Swap.take_locks

        def refresh_then_lock(self_, record):
            put(self_.login_file, refreshed)  # Claude Code refreshed between our read and our lock.
            original(self_, record)

        swap.Swap.take_locks = refresh_then_lock
        try:
            with self.assertRaises(swap.Refused) as caught:
                self.pool.swap().promote()
        finally:
            swap.Swap.take_locks = original
        self.assertEqual(caught.exception.code, "changed_underneath")
        self.assertEqual(self.pool.slot_file().read_bytes(), refreshed)
        self.assertEqual(self.pool.swap().status()["state"], "verified")
        self.assertEqual(self.pool.swap().promote()["state"], "promoted")
        self.assertEqual((self.pool.state / "login-swap/slot-1/previous.json").read_bytes(), refreshed)

    def test_revert_puts_back_only_over_the_promoted_login(self):
        self.staged()
        self.pool.swap().promote()
        # The promoted login refreshed itself: still the same login.
        put(self.pool.slot_file(), login_bytes("NEW-refreshed", self.pool.now + 30 * DAY))
        result = self.pool.swap().revert()
        self.assertEqual(result["state"], "reverted")
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)
        self.assertEqual(self.pool.swap().revert()["state"], "reverted")
        self.assertPrivateOutput(result)

    def test_revert_refuses_a_newer_or_unknown_login(self):
        self.staged()
        self.pool.swap().promote()
        newer = login_bytes("NEWER", self.pool.now + 31 * DAY)
        put(self.pool.slot_file(), newer)
        with self.assertRaises(swap.Refused) as caught:
            self.pool.swap().revert()
        self.assertEqual(caught.exception.code, "newer_login")
        self.assertEqual(self.pool.slot_file().read_bytes(), newer)
        put(self.pool.slot_file(), b"{}")
        with self.assertRaises(swap.Refused) as caught:
            self.pool.swap().revert()
        self.assertEqual(caught.exception.code, "unknown_login")

    def test_revert_after_a_cut_finishes(self):
        self.staged()
        self.pool.swap().promote()
        with self.assertRaises(Cut):
            self.pool.swap(cut=cut_at("put_back")).revert()
        self.assertEqual(self.pool.swap().revert()["state"], "reverted")
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)

    def test_revert_before_promote_drops_the_stage_only(self):
        self.staged()
        self.assertEqual(self.pool.swap().revert()["state"], "cancelled")
        self.assertFalse((self.pool.state / "login-swap/slot-1/stage").exists())
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)

    def test_bound_to_slot_account_and_directory(self):
        self.staged()
        self.pool.edit_pool(lambda d: d["accounts"][0].update(email="someone@example.invalid"))
        with self.assertRaises(swap.Refused) as caught:
            self.pool.swap().promote()
        self.assertEqual(caught.exception.code, "account_changed")
        self.pool.edit_pool(lambda d: d["accounts"][0].update(email="ai002@example.invalid"))
        moved = self.pool.root / "elsewhere"
        moved.mkdir(mode=0o700)
        self.pool.edit_pool(lambda d: d["accounts"][0].update(configurationDirectory=str(moved)))
        with self.assertRaises(swap.Refused) as caught:
            self.pool.swap("slot-1").promote()
        self.assertEqual(caught.exception.code, "slot_changed")
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)

    def test_one_slot_at_a_time(self):
        self.pool.swap().stage_login()
        with self.assertRaises(swap.Refused) as caught:
            self.pool.swap("ai003").stage_login()
        self.assertEqual(caught.exception.code, "another_slot_active")
        self.pool.swap().revert()
        self.assertEqual(self.pool.swap("ai003").stage_login()["state"], "staged")

    def test_no_answer_or_overwritten_is_not_success(self):
        self.staged()
        (self.pool.home / "fake-probe-fail").write_text("")
        self.assertEqual(self.pool.swap().promote()["state"], "promoted_unverified")
        (self.pool.home / "fake-probe-fail").unlink()
        self.assertEqual(self.pool.swap().promote()["state"], "promoted")
        # An old login written back over the promoted one is reported, not hidden.
        self.pool.swap().revert()
        self.pool.swap().stage_login()
        self.staged(token="NEW2")
        original = swap.Swap.answers
        swap.Swap.answers = lambda self_: put(self_.login_file, self.old) or True
        try:
            self.pool.swap().promote()
        finally:
            swap.Swap.answers = original
        self.assertEqual(self.pool.swap().status()["state"], "promoted")
        record = self.pool.swap().record()
        self.assertEqual(self.pool.swap().verdict(record["stagedEnd"], "promoted"), "overwritten")

    def test_cli_output_and_confirm(self):
        def run(*argv):
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                code = swap.main([*argv])
            return code, [json.loads(line) for line in out.getvalue().splitlines()]

        code, lines = run("list", str(self.pool.file))
        self.assertEqual(code, 0)
        self.assertEqual([line.get("slot") for line in lines], ["slot-1", "ai003", None])
        self.assertEqual(lines[-1], {"active": 0, "count": 2})
        for line in lines[:-1]:
            self.assertEqual(set(line), {"slot", "state", "currentEnd", "stagedEnd", "previousEnd"})
        self.assertPrivateOutput(lines)
        code, lines = run("promote", str(self.pool.file), "ai002")
        self.assertEqual((code, lines), (1, [{"slot": "slot-1", "refused": "confirm_required"}]))


if __name__ == "__main__":
    unittest.main()
