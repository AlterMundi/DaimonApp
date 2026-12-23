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
import json, os, stat, sys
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
    print("Open https://claude.example.invalid/oauth/authorize?state=PRIVATELINK")
    print("PRIVATELINK on stderr", file=sys.stderr)
    output = cfg.parent / "login.txt"
    (home / "seen-login-output").write_text(oct(stat.S_IMODE(output.stat().st_mode)))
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
                                   "accounts": accounts, "failover": True}).encode())

    def swap(self, name="ai002", **kw):
        return swap.Swap(str(self.file), name, home=str(self.home), lock_wait=kw.pop("lock_wait", 0.3), **kw)

    def run(self, command, name="ai002", **kw):
        swapper = self.swap(name, **kw)
        return swapper.exclusive(getattr(swapper, command))

    def sign_in(self, email="ai002@example.invalid", end_days=30, token="NEW", method="claude.ai"):
        (self.home / "fake-login.json").write_text(json.dumps(
            {"email": email, "end": self.now + end_days * DAY, "token": token, "method": method}))

    def staged(self, **sign):
        self.sign_in(**sign)
        if (self.swap().record() or {}).get("state") not in ("staged", "verified"):
            self.run("stage_login")
        return self.run("login")

    def slot_file(self, name="ai002"):
        return self.dirs[name] / ".credentials.json"

    def leftovers(self, name="ai002"):
        """Lock or temporary directories of any kind left in the slot."""
        return sorted(p.name for p in self.dirs[name].iterdir()
                      if p.name in swap.LOCKS or p.name.startswith(swap.TEMP_PREFIX))

    def edit_pool(self, change):
        data = json.loads(self.file.read_text())
        change(data)
        put(self.file, json.dumps(data).encode())


class Cut(Exception):
    pass


def cutter(step):
    def cut(name):
        if name == step:
            raise Cut(name)
    return cut


def interrupted(pool, command, step, mode):
    """Run `command` cut at `step`: an error (cleanup runs) or a kill (nothing after the cut runs)."""
    swapper = pool.swap(cut=cutter(step))
    if mode == "kill":
        swapper.release_locks = lambda record: None
    try:
        swapper.exclusive(getattr(swapper, command))
    except Cut:
        return True
    return False


LOCK_STEPS = [f"{kind}:{name}" for name in swap.LOCKS for kind in ("made", "recorded", "placed")]
PROMOTE_STEPS = LOCK_STEPS + ["locked", "backed_up", "swapped", "replaced", "released", "cleaned", "answered"]
REVERT_STEPS = LOCK_STEPS + ["locked", "put_back", "released", "cleaned", "answered"]


class LoginSwapTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.pool = Pool(self.temporary.name)
        self.old = self.pool.slot_file().read_bytes()

    def tearDown(self):
        self.temporary.cleanup()

    def assertPrivateOutput(self, value):
        text = json.dumps(value)
        for forbidden in ("example.invalid", self.temporary.name, "sk-ant", "login-ai", "Xy12", "PRIVATELINK"):
            self.assertNotIn(forbidden, text)

    def test_stage_awaits_then_verifies_without_touching_the_slot(self):
        first = self.pool.run("stage_login")
        self.assertEqual((first["slot"], first["state"], first["login"]), ("slot-1", "staged", "awaiting"))
        result = self.pool.staged()
        self.assertEqual(result["state"], "verified")
        self.assertEqual(result["stagedEnd"], swap.day(self.pool.now + 30 * DAY))
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)
        stage = self.pool.state / "login-swap" / "slot-1" / "stage"
        self.assertEqual(stat.S_IMODE(stage.stat().st_mode), 0o700)
        self.assertPrivateOutput(result)

    def test_login_output_goes_only_to_a_private_file_removed_afterwards(self):
        self.pool.run("stage_login")
        self.pool.sign_in()
        captured = tempfile.TemporaryFile()
        saved = os.dup(1), os.dup(2)
        os.dup2(captured.fileno(), 1)
        os.dup2(captured.fileno(), 2)
        try:
            result = self.pool.run("login")
        finally:
            os.dup2(saved[0], 1)
            os.dup2(saved[1], 2)
            os.close(saved[0])
            os.close(saved[1])
        captured.seek(0)
        printed = captured.read()
        captured.close()
        self.assertNotIn(b"PRIVATELINK", printed)
        self.assertEqual((self.pool.home / "seen-login-output").read_text(), "0o600")
        self.assertFalse((self.pool.state / "login-swap/slot-1/login.txt").exists())
        self.assertEqual(result["state"], "verified")
        self.assertPrivateOutput(result)

    def test_stage_refuses_other_account_console_or_not_later(self):
        for sign, code in ((dict(email="ai003@example.invalid"), "other_account"),
                           (dict(method="console"), "not_first_party"),
                           (dict(end_days=3), "not_later")):
            with self.subTest(code=code):
                with self.assertRaises(swap.Refused) as caught:
                    self.pool.staged(**sign)
                self.assertEqual(caught.exception.code, code)
                self.pool.run("revert")
                self.assertEqual(self.pool.slot_file().read_bytes(), self.old)

    def test_slot_by_directory_name_reports_pool_name(self):
        self.assertEqual(self.pool.swap("ai002").slot, "slot-1")
        self.assertEqual(self.pool.swap("login-ai003").slot, "ai003")
        with self.assertRaises(swap.Refused):
            self.pool.swap("ai009")

    def test_preflight_reads_dependants_and_takers_only(self):
        pool = self.pool.swap().pool
        with contextlib.closing(swap.pooler.database(pool)) as db:
            db.execute("INSERT INTO pins VALUES('n1','ai002@example.invalid',?, 'b')", (str(self.pool.dirs["ai002"]),))
            db.execute("INSERT INTO pins VALUES('n2','ai002@example.invalid',?, 'b')", (str(self.pool.dirs["ai002"]),))
            db.execute("INSERT INTO console_handoffs VALUES('n1',1,'sdk/v1','sdk/v1','ai002@example.invalid',NULL,'b')")
            db.execute("INSERT INTO usage VALUES('ai003@example.invalid','five_hour',0.25,?, 'allowed', ?)",
                       (int(time.time()) + 3600, int(time.time())))
        before = (self.pool.state / "rotation.sqlite3").read_bytes()
        result = self.pool.swap().preflight()
        self.assertEqual((result["pinnedSessions"], result["consoles"], result["takeoverSlots"]), (2, 1, 1))
        self.assertEqual(result["others"], [{"slot": "ai003", "state": "available", "headroomPercent": 75,
                                             "loginEnd": swap.day(self.pool.now + 4 * DAY)}])
        self.assertEqual((self.pool.state / "rotation.sqlite3").read_bytes(), before)
        self.assertPrivateOutput(result)

    def test_promote_replaces_only_the_login_file_and_proves_it(self):
        self.pool.staged()
        result = self.pool.run("promote")
        self.assertEqual(result["state"], "promoted")
        staged = self.pool.slot_file().read_bytes()
        self.assertIn(b"NEW", staged)
        self.assertEqual(stat.S_IMODE(self.pool.slot_file().stat().st_mode), 0o600)
        self.assertEqual((self.pool.dirs["ai002"] / ".claude.json").read_text(), '{"history": "kept"}')
        self.assertEqual((self.pool.state / "login-swap/slot-1/previous.json").read_bytes(), self.old)
        self.assertFalse((self.pool.state / "login-swap/slot-1/stage").exists())
        self.assertEqual((self.pool.dirs["ai002"] / "probe.log").read_text(), "probe\n")
        self.assertEqual(self.pool.leftovers(), [])
        self.assertEqual(result["previousEnd"], swap.day(self.pool.now + 4 * DAY))
        self.assertPrivateOutput(result)
        # Again: it checks again (a second answer), it does not repeat the old verdict.
        self.assertEqual(self.pool.run("promote")["state"], "promoted")
        self.assertEqual((self.pool.dirs["ai002"] / "probe.log").read_text(), "probe\nprobe\n")

    def test_every_cut_of_promote_and_revert_finishes_when_run_again(self):
        cases = [("promote", step, mode) for step in PROMOTE_STEPS for mode in ("error", "kill")]
        cases += [("revert", step, mode) for step in REVERT_STEPS for mode in ("error", "kill")]
        for command, step, mode in cases:
            with self.subTest(command=command, step=step, mode=mode), tempfile.TemporaryDirectory() as root:
                pool = Pool(root)
                old = pool.slot_file().read_bytes()
                pool.staged()
                if command == "revert":
                    self.assertEqual(pool.run("promote")["state"], "promoted")
                staged = (pool.slot_file().read_bytes() if command == "revert"
                          else (pool.state / "login-swap/slot-1/stage/.credentials.json").read_bytes())
                self.assertTrue(interrupted(pool, command, step, mode))
                result = pool.run(command)
                self.assertEqual(result["state"], "promoted" if command == "promote" else "reverted")
                self.assertEqual(pool.slot_file().read_bytes(), staged if command == "promote" else old)
                self.assertEqual((pool.state / "login-swap/slot-1/previous.json").read_bytes(), old)
                self.assertEqual(pool.leftovers(), [])
                self.assertIsNone(pool.swap().record().get("locks"))

    def test_a_lock_that_is_not_ours_is_left_alone_however_old(self):
        self.pool.staged()
        held = self.pool.dirs["ai002"] / ".oauth_refresh.lock"
        os.mkdir(held)
        os.utime(held, (time.time() - 3600, time.time() - 3600))
        for _ in range(2):
            with self.assertRaises(swap.Refused) as caught:
                self.pool.run("promote")
            self.assertEqual(caught.exception.code, "busy")
            self.assertTrue(held.is_dir())
            self.assertEqual(self.pool.leftovers(), [".oauth_refresh.lock"])
            self.assertIsNone(self.pool.swap().record().get("locks"))
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)
        os.rmdir(held)
        self.assertEqual(self.pool.run("promote")["state"], "promoted")

    def test_busy_keeps_the_record_of_a_lock_still_ours(self):
        self.pool.staged()
        self.assertTrue(interrupted(self.pool, "promote", "placed:.oauth_refresh.lock", "kill"))
        foreign = self.pool.dirs["ai002"] / ".storage-write.lock"
        os.mkdir(foreign)
        # The run recovers its own orphan first; the foreign lock makes it busy and stays.
        with self.assertRaises(swap.Refused) as caught:
            self.pool.run("promote")
        self.assertEqual(caught.exception.code, "busy")
        self.assertEqual(self.pool.leftovers(), [".storage-write.lock"])
        os.rmdir(foreign)
        self.assertEqual(self.pool.run("promote")["state"], "promoted")

    def test_one_command_at_a_time(self):
        self.pool.staged()
        outer = self.pool.swap()
        inner = self.pool.swap()
        with self.assertRaises(swap.Refused) as caught:
            outer.exclusive(lambda: inner.exclusive(inner.promote))
        self.assertEqual(caught.exception.code, "in_progress")

    def test_a_write_in_the_lock_window_stops_the_swap(self):
        self.pool.staged()
        refreshed = login_bytes("OLDai002-refreshed", self.pool.now + 4 * DAY)
        original = swap.Swap.take_locks

        def refresh_then_lock(self_, record):
            put(self_.login_file, refreshed)  # Claude Code refreshed between our read and our lock.
            original(self_, record)

        swap.Swap.take_locks = refresh_then_lock
        try:
            with self.assertRaises(swap.Refused) as caught:
                self.pool.run("promote")
        finally:
            swap.Swap.take_locks = original
        self.assertEqual(caught.exception.code, "changed_underneath")
        self.assertEqual(self.pool.slot_file().read_bytes(), refreshed)
        self.assertEqual(self.pool.swap().status()["state"], "verified")
        self.assertEqual(self.pool.run("promote")["state"], "promoted")
        self.assertEqual((self.pool.state / "login-swap/slot-1/previous.json").read_bytes(), refreshed)

    def test_resuming_a_kept_copy_checks_the_staged_login_again(self):
        stage_file = self.pool.state / "login-swap/slot-1/stage/.credentials.json"
        account_file = self.pool.state / "login-swap/slot-1/stage/fake-account"
        cases = ((lambda: put(stage_file, login_bytes("OTHER", self.pool.now + 30 * DAY)), "login_missing"),
                 (lambda: account_file.write_text('{"email": "ai003@example.invalid"}'), "other_account"))
        for tamper, code in cases:
            with self.subTest(code=code):
                self.pool.staged()
                self.assertTrue(interrupted(self.pool, "promote", "backed_up", "kill"))
                saved = stage_file.read_bytes(), account_file.read_text()
                tamper()
                with self.assertRaises(swap.Refused) as caught:
                    self.pool.run("promote")
                self.assertEqual(caught.exception.code, code)
                self.assertEqual(self.pool.slot_file().read_bytes(), self.old)
                put(stage_file, saved[0])
                account_file.write_text(saved[1])
                self.assertEqual(self.pool.run("revert")["state"], "cancelled")

    def test_promoted_only_when_the_file_still_holds_it_after_the_answer(self):
        self.pool.staged()
        original = swap.Swap.answers
        swap.Swap.answers = lambda self_: put(self_.login_file, self.old) or True
        try:
            self.assertEqual(self.pool.run("promote")["state"], "overwritten")
            self.assertEqual(self.pool.run("promote")["state"], "overwritten")
        finally:
            swap.Swap.answers = original
        # The old login is back in the slot: revert confirms that, verified.
        self.assertEqual(self.pool.run("revert")["state"], "reverted")

    def test_a_refresh_of_the_promoted_login_still_counts(self):
        self.pool.staged()
        self.pool.run("promote")
        put(self.pool.slot_file(), login_bytes("NEW-refreshed", self.pool.now + 30 * DAY))
        self.assertEqual(self.pool.run("promote")["state"], "promoted")

    def test_an_unconfirmed_promotion_stays_open_until_revert_or_close(self):
        self.pool.staged()
        (self.pool.home / "fake-probe-fail").write_text("")
        self.assertEqual(self.pool.run("promote")["state"], "promoted_unverified")
        with self.assertRaises(swap.Refused) as caught:
            self.pool.run("stage_login")
        self.assertEqual((caught.exception.code, caught.exception.detail), ("operation_open",
                                                                            {"exits": ["promote", "revert"]}))
        with self.assertRaises(swap.Refused) as caught:
            self.pool.run("close")
        self.assertEqual(caught.exception.code, "not_confirmed")
        self.assertTrue((self.pool.state / "login-swap/slot-1/previous.json").exists())
        (self.pool.home / "fake-probe-fail").unlink()
        self.assertEqual(self.pool.run("revert")["state"], "reverted")
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)

    def test_close_after_confirmation_deletes_the_kept_login(self):
        self.pool.staged()
        self.pool.run("promote")
        result = self.pool.run("close")
        self.assertEqual((result["state"], result["closedAs"]), ("closed", "promoted"))
        self.assertFalse((self.pool.state / "login-swap/slot-1/previous.json").exists())
        with self.assertRaises(swap.Refused) as caught:
            self.pool.run("revert")
        self.assertEqual(caught.exception.code, "closed")
        self.assertEqual(self.pool.run("stage_login")["state"], "staged")

    def test_revert_puts_back_only_over_the_promoted_login(self):
        self.pool.staged()
        self.pool.run("promote")
        put(self.pool.slot_file(), login_bytes("NEW-refreshed", self.pool.now + 30 * DAY))
        result = self.pool.run("revert")
        self.assertEqual(result["state"], "reverted")
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)
        self.assertEqual(self.pool.run("revert")["state"], "reverted")
        self.assertPrivateOutput(result)

    def test_revert_refuses_a_newer_or_unknown_login(self):
        self.pool.staged()
        self.pool.run("promote")
        newer = login_bytes("NEWER", self.pool.now + 31 * DAY)
        put(self.pool.slot_file(), newer)
        with self.assertRaises(swap.Refused) as caught:
            self.pool.run("revert")
        self.assertEqual(caught.exception.code, "newer_login")
        self.assertEqual(self.pool.slot_file().read_bytes(), newer)
        put(self.pool.slot_file(), b"{}")
        with self.assertRaises(swap.Refused) as caught:
            self.pool.run("revert")
        self.assertEqual(caught.exception.code, "unknown_login")

    def test_revert_before_promote_drops_the_stage_only(self):
        self.pool.staged()
        self.assertEqual(self.pool.run("revert")["state"], "cancelled")
        self.assertFalse((self.pool.state / "login-swap/slot-1/stage").exists())
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)

    def test_bound_to_slot_account_and_directory(self):
        self.pool.staged()
        self.pool.edit_pool(lambda d: d["accounts"][0].update(email="someone@example.invalid"))
        with self.assertRaises(swap.Refused) as caught:
            self.pool.run("promote")
        self.assertEqual(caught.exception.code, "account_changed")
        self.pool.edit_pool(lambda d: d["accounts"][0].update(email="ai002@example.invalid"))
        moved = self.pool.root / "elsewhere"
        moved.mkdir(mode=0o700)
        self.pool.edit_pool(lambda d: d["accounts"][0].update(configurationDirectory=str(moved)))
        with self.assertRaises(swap.Refused) as caught:
            self.pool.run("promote", "slot-1")
        self.assertEqual(caught.exception.code, "slot_changed")
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)

    def test_one_slot_at_a_time(self):
        self.pool.run("stage_login")
        with self.assertRaises(swap.Refused) as caught:
            self.pool.run("stage_login", "ai003")
        self.assertEqual(caught.exception.code, "another_slot_active")
        self.pool.run("revert")
        self.assertEqual(self.pool.run("stage_login", "ai003")["state"], "staged")

    def test_cli_output_and_confirm(self):
        def run(*argv):
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                code = swap.main([*argv])
            return code, [json.loads(line) for line in out.getvalue().splitlines()]

        code, lines = run("list", str(self.pool.file))
        self.assertEqual(code, 0)
        self.assertEqual([line.get("slot") for line in lines], ["slot-1", "ai003", None])
        self.assertEqual(lines[-1], {"open": 0, "count": 2})
        for line in lines[:-1]:
            self.assertEqual(set(line), {"slot", "state", "currentEnd", "stagedEnd", "previousEnd"})
        self.assertPrivateOutput(lines)
        for command in ("promote", "revert", "close"):
            code, lines = run(command, str(self.pool.file), "ai002")
            self.assertEqual((code, lines), (1, [{"slot": "slot-1", "refused": "confirm_required"}]))


if __name__ == "__main__":
    unittest.main()
