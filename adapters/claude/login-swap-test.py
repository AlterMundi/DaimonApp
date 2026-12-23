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
    if creds() is None:
        print(json.dumps({"loggedIn": False})); sys.exit(1)
    acct = json.loads((cfg / "fake-account").read_text())
    print(json.dumps({"loggedIn": True, "authMethod": acct.get("method", "claude.ai"), "apiProvider": "firstParty",
                      "apiKeySource": None, "email": acct["email"], "subscriptionType": "max"}))
elif args[:1] == ["-p"]:
    with open(cfg / "probe.log", "a") as log:
        log.write("probe\n")
    if creds() is None or (home / "fake-probe-fail").exists():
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
    """Two slots, ai002 (unnamed, first) and ai003, and a separate signed-in directory per slot."""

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
        self.dirs, self.new, accounts = {}, {}, []
        for name in ("ai002", "ai003"):
            config = self.root / f"login-{name}.Xy12" / "config"
            config.mkdir(parents=True, mode=0o700)
            os.chmod(config.parent, 0o700)
            put(config / ".credentials.json", login_bytes(f"OLD{name}", self.now + 4 * DAY))
            (config / "fake-account").write_text(json.dumps({"email": f"{name}@example.invalid"}))
            (config / ".claude.json").write_text('{"history": "kept"}')
            self.dirs[name] = config
            self.new[name] = self.root / f"new-{name}"
            self.new[name].mkdir(mode=0o700)
            self.sign_in(name)
            entry = {"email": f"{name}@example.invalid", "configurationDirectory": str(config)}
            if name == "ai003":
                entry["slot"] = "ai003"
            accounts.append(entry)
        self.file = self.root / "pool.json"
        put(self.file, json.dumps({"binary": str(self.binary), "stateDirectory": str(self.state),
                                   "accounts": accounts, "failover": True}).encode())

    def sign_in(self, name="ai002", email=None, end_days=30, token="NEW", method="claude.ai"):
        put(self.new[name] / ".credentials.json", login_bytes(token + name, self.now + end_days * DAY))
        (self.new[name] / "fake-account").write_text(json.dumps(
            {"email": email or f"{name}@example.invalid", "method": method}))

    def slot(self, name="ai002", **kw):
        return swap.Slot(str(self.file), name, home=str(self.home), lock_wait=kw.pop("lock_wait", 0.2), **kw)

    def check(self, name="ai002", **kw):
        return self.slot(name, **kw).check(str(self.new[name]))

    def swap(self, name="ai002", **kw):
        return self.slot(name, **kw).swap(str(self.new[name]))

    def slot_file(self, name="ai002"):
        return self.dirs[name] / ".credentials.json"

    def leftovers(self, name="ai002"):
        return sorted(p.name for p in self.dirs[name].iterdir()
                      if p.name in swap.LOCKS or p.name == swap.MARKER or p.name.startswith(".login-swap"))

    def lapse(self, name="ai002"):
        """What Claude Code does with a lock older than about a minute at its next refresh."""
        for lock in swap.LOCKS:
            with contextlib.suppress(FileNotFoundError):
                os.rmdir(self.dirs[name] / lock)


class Cut(Exception):
    pass


def tree(path):
    return sorted((str(p.relative_to(path)), p.read_bytes() if p.is_file() else None)
                  for p in Path(path).rglob("*"))


STEPS = ("checked", "locked", "copied", "replaced", "released", "answered")
HOLDING = ("locked", "copied", "replaced")


class LoginSwapTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.pool = Pool(self.temporary.name)
        self.old = self.pool.slot_file().read_bytes()
        self.new = (self.pool.new["ai002"] / ".credentials.json").read_bytes()

    def tearDown(self):
        self.temporary.cleanup()

    def assertPrivate(self, value):
        text = json.dumps(value)
        for forbidden in ("example.invalid", self.temporary.name, "sk-ant", "login-ai", "Xy12", "new-ai"):
            self.assertNotIn(forbidden, text)

    def test_check_is_ready_and_writes_nothing(self):
        before = tree(self.pool.root)
        result = self.pool.check()
        self.assertEqual(result, {"slot": "slot-1", "state": "ready", "currentEnd": swap.day(self.pool.now + 4 * DAY),
                                  "newEnd": swap.day(self.pool.now + 30 * DAY)})
        self.assertEqual(tree(self.pool.root), before)
        self.assertPrivate(result)

    def test_check_rejects(self):
        cases = [(dict(email="ai003@example.invalid"), "other_account"),
                 (dict(method="console"), "not_first_party"),
                 (dict(end_days=3), "not_later"),
                 (dict(end_days=1), "not_later")]
        for sign, code in cases:
            with self.subTest(code=code, sign=sign):
                self.pool.sign_in(**sign)
                with self.assertRaises(swap.Refused) as caught:
                    self.pool.check()
                self.assertEqual(caught.exception.code, code)
                with self.assertRaises(swap.Refused):
                    self.pool.swap()
                self.assertEqual(self.pool.slot_file().read_bytes(), self.old)
        slot = self.pool.slot()
        for directory, code in ((self.pool.dirs["ai003"], "not_a_separate_directory"),
                                (self.pool.dirs["ai002"].parent, "not_a_separate_directory"),
                                (self.pool.root / "missing", "directory_not_private")):
            with self.subTest(code=code), self.assertRaises(swap.Refused) as caught:
                slot.check(str(directory))
            self.assertEqual(caught.exception.code, code)
        os.chmod(self.pool.new["ai002"], 0o755)
        with self.assertRaises(swap.Refused) as caught:
            self.pool.check()
        self.assertEqual(caught.exception.code, "directory_not_private")

    def test_swap_replaces_only_the_login_file_and_proves_it(self):
        result = self.pool.swap()
        self.assertEqual(result["state"], "swapped")
        self.assertEqual(self.pool.slot_file().read_bytes(), self.new)
        self.assertEqual(stat.S_IMODE(self.pool.slot_file().stat().st_mode), 0o600)
        previous = self.pool.state / "login-swap" / "slot-1.previous.json"
        self.assertEqual(previous.read_bytes(), self.old)
        self.assertEqual(stat.S_IMODE(previous.stat().st_mode), 0o600)
        self.assertFalse((self.pool.new["ai002"] / ".credentials.json").exists())
        self.assertEqual((self.pool.dirs["ai002"] / ".claude.json").read_text(), '{"history": "kept"}')
        self.assertEqual((self.pool.dirs["ai002"] / "probe.log").read_text(), "probe\n")
        self.assertEqual(self.pool.leftovers(), [])
        self.assertPrivate(result)
        with self.assertRaises(swap.Refused) as caught:
            self.pool.swap()
        self.assertEqual(caught.exception.code, "no_new_login")

    def test_every_cut_leaves_the_slot_whole_and_the_next_swap_finishes(self):
        for step in STEPS:
            for mode in ("error", "kill"):
                with self.subTest(step=step, mode=mode), tempfile.TemporaryDirectory() as root:
                    pool = Pool(root)
                    old = pool.slot_file().read_bytes()
                    new = (pool.new["ai002"] / ".credentials.json").read_bytes()

                    def cut(name):
                        if name == step:
                            raise Cut(name)

                    slot = pool.slot(cut=cut)
                    killed = mode == "kill" and step in HOLDING
                    if killed:
                        slot.release = lambda taken: None  # killed holding the locks: they stay
                    with self.assertRaises(Cut):
                        slot.swap(str(pool.new["ai002"]))
                    self.assertIn(pool.slot_file().read_bytes(), (old, new))
                    self.assertTrue((pool.new["ai002"] / ".credentials.json").exists())
                    if killed and step != "replaced":
                        with self.assertRaises(swap.Refused) as caught:
                            pool.swap()
                        self.assertEqual((caught.exception.code, caught.exception.detail["owner"]),
                                         ("lock_held", "login-swap"))
                        self.assertIn(pool.slot_file().read_bytes(), (old, new))
                        pool.lapse()
                    elif not killed:
                        self.assertEqual(pool.leftovers(), [])
                    self.assertEqual(pool.swap()["state"], "swapped")
                    self.assertEqual(pool.slot_file().read_bytes(), new)
                    self.assertEqual((pool.state / "login-swap/slot-1.previous.json").read_bytes(), old)
                    if killed and step == "replaced":
                        # Already holding the new login: confirmed without locks; the killed run's
                        # locks lapse for Claude Code after about a minute.
                        pool.lapse()
                        self.assertEqual(pool.leftovers(), [swap.MARKER])
                    else:
                        self.assertEqual(pool.leftovers(), [])

    def test_a_lock_that_exists_is_shown_and_never_touched(self):
        held = self.pool.dirs["ai002"] / ".oauth_refresh.lock"
        os.mkdir(held)
        os.utime(held, (time.time() - 3600, time.time() - 3600))
        with self.assertRaises(swap.Refused) as caught:
            self.pool.swap()
        self.assertEqual(caught.exception.code, "lock_held")
        self.assertEqual(caught.exception.detail["owner"], "other")
        self.assertGreaterEqual(caught.exception.detail["ageSeconds"], 3600)
        self.assertTrue(held.is_dir())
        self.assertEqual(self.pool.leftovers(), [".oauth_refresh.lock"])
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)

    def test_own_locks_are_released_on_an_error(self):
        original = swap.write_private

        def failing(path, raw):
            if Path(path).name == ".credentials.json":
                raise OSError("disk")
            original(path, raw)

        swap.write_private = failing
        try:
            with self.assertRaises(OSError):
                self.pool.swap()
        finally:
            swap.write_private = original
        self.assertEqual(self.pool.leftovers(), [])
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)

    def test_a_change_under_the_locks_stops_the_swap(self):
        refreshed = login_bytes("OLDai002-refreshed", self.pool.now + 4 * DAY)
        slot = self.pool.slot(cut=lambda name: name == "locked" and put(self.pool.slot_file(), refreshed))
        with self.assertRaises(swap.Refused) as caught:
            slot.swap(str(self.pool.new["ai002"]))
        self.assertEqual(caught.exception.code, "changed_underneath")
        self.assertEqual(self.pool.slot_file().read_bytes(), refreshed)
        self.assertEqual(self.pool.leftovers(), [])
        self.assertEqual(self.pool.swap()["state"], "swapped")

    def test_one_bounded_copy_per_slot(self):
        self.pool.swap()
        self.pool.sign_in(end_days=31, token="NEWER")
        self.assertEqual(self.pool.swap()["state"], "swapped")
        self.assertEqual(sorted(p.name for p in (self.pool.state / "login-swap").iterdir()), ["slot-1.previous.json"])
        self.assertEqual((self.pool.state / "login-swap/slot-1.previous.json").read_bytes(), self.new)

    def test_unconfirmed_keeps_the_new_copy_and_a_rerun_confirms(self):
        (self.pool.home / "fake-probe-fail").write_text("")
        self.assertEqual(self.pool.swap()["state"], "unconfirmed")
        self.assertTrue((self.pool.new["ai002"] / ".credentials.json").exists())
        (self.pool.home / "fake-probe-fail").unlink()
        self.assertEqual(self.pool.check()["state"], "already_swapped")
        self.assertEqual(self.pool.swap()["state"], "swapped")
        self.assertEqual((self.pool.state / "login-swap/slot-1.previous.json").read_bytes(), self.old)

    def test_old_login_back_after_the_answer_is_unconfirmed_and_a_rerun_swaps_again(self):
        original = swap.Slot.answers
        swap.Slot.answers = lambda self_: put(self_.login_file, self.old) or True
        try:
            self.assertEqual(self.pool.swap()["state"], "unconfirmed")
        finally:
            swap.Slot.answers = original
        self.assertEqual(self.pool.slot_file().read_bytes(), self.old)
        self.assertEqual(self.pool.swap()["state"], "swapped")
        self.assertEqual(self.pool.slot_file().read_bytes(), self.new)

    def test_a_refresh_of_the_new_login_counts_as_it(self):
        (self.pool.home / "fake-probe-fail").write_text("")
        self.pool.swap()
        put(self.pool.slot_file(), login_bytes("NEWai002-refreshed", self.pool.now + 30 * DAY))
        (self.pool.home / "fake-probe-fail").unlink()
        self.assertEqual(self.pool.swap()["state"], "swapped")

    def test_one_slot_only_and_no_other_slot_blocked(self):
        slot = self.pool.slot(cut=lambda name: (_ for _ in ()).throw(Cut()) if name == "copied" else None)
        slot.release = lambda taken: None
        with self.assertRaises(Cut):
            slot.swap(str(self.pool.new["ai002"]))
        self.assertEqual(self.pool.slot_file("ai003").read_bytes(),
                         login_bytes("OLDai003", self.pool.now + 4 * DAY))
        self.assertEqual(self.pool.swap("ai003")["state"], "swapped")
        self.assertEqual(self.pool.leftovers("ai003"), [])

    def test_preflight_reads_dependants_and_takers_only(self):
        pool = self.pool.slot().pool
        with contextlib.closing(swap.pooler.database(pool)) as db:
            for native in ("n1", "n2"):
                db.execute("INSERT INTO pins VALUES(?, 'ai002@example.invalid', ?, 'b')",
                           (native, str(self.pool.dirs["ai002"])))
            db.execute("INSERT INTO console_handoffs VALUES('n1',1,'sdk/v1','sdk/v1','ai002@example.invalid',NULL,'b')")
            db.execute("INSERT INTO usage VALUES('ai003@example.invalid','five_hour',0.25,?, 'allowed', ?)",
                       (int(time.time()) + 3600, int(time.time())))
        before = tree(self.pool.root)
        result = self.pool.slot().preflight()
        self.assertEqual((result["pinnedSessions"], result["consoles"], result["takeoverSlots"]), (2, 1, 1))
        self.assertEqual(result["others"], [{"slot": "ai003", "state": "available", "headroomPercent": 75,
                                             "loginEnd": swap.day(self.pool.now + 4 * DAY)}])
        self.assertEqual(tree(self.pool.root), before)
        self.assertPrivate(result)

    def test_cli_has_only_three_commands_and_needs_confirm(self):
        def run(*argv):
            out = io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
                try:
                    code = swap.main([*argv])
                except SystemExit as exit:
                    code = exit.code
            return code, [json.loads(line) for line in out.getvalue().splitlines()]

        pool, new = str(self.pool.file), str(self.pool.new["ai002"])
        self.assertEqual(run("swap", pool, "ai002", new), (1, [{"slot": "slot-1", "refused": "confirm_required"}]))
        for removed in ("stage", "promote", "revert", "close", "login", "list", "status"):
            self.assertEqual(run(removed, pool, "ai002")[0], 2)
        for name in ("stage_login", "promote", "revert", "close", "record", "recover"):
            self.assertFalse(hasattr(swap.Slot, name))
        self.assertFalse(hasattr(swap, "Swap"))


if __name__ == "__main__":
    unittest.main()
