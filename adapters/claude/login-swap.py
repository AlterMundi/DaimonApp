#!/usr/bin/env python3
"""Put a new login, signed in in its own private directory, into one Claude pool slot.

    login-swap.py preflight POOL SLOT
    login-swap.py check     POOL SLOT DIR
    login-swap.py swap      POOL SLOT DIR --confirm SLOT

SLOT is the pool's slot name, or the name of the slot's directory (`ai002`).
DIR is a private directory (0700) where someone signed in with
`claude auth login --claudeai` (docs/claude-credential-pool.md#login-swap).

preflight  Read-only: who depends on the slot and who could take its sessions.
check      Writes nothing. DIR's login is first-party, the slot's account
           (compared, never printed), and ends later than the slot's.
swap       One short process: check again; take Claude Code's own locks in
           the slot (`.oauth_refresh.lock`, then `.storage-write.lock`, empty
           mkdir locks, waited for, never taken from anyone); read the slot's
           login again and go on only if it did not change; keep it as the
           slot's one previous copy (0600, replaced by the next swap); replace
           the slot's `.credentials.json` atomically; release the locks on
           every exit. Then one real answer from the slot and a fresh read of
           its file. Only when that confirms is DIR's copy deleted. Run again
           when the slot already holds DIR's login: it says so, confirms, and
           ends well. A cut anywhere leaves the slot with the old login or the
           new one, whole, and running `swap` again repeats or confirms.

The tool keeps no other state and nothing of it blocks another slot. Output
names slots, states, dates and counts only: never an account, path, link,
code or token.
"""
import argparse
import contextlib
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("claude_account_pool", HERE / "account-pool.py")
pooler = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(pooler)

# Claude Code's own locks around an OAuth refresh and a credential write, in
# the order it takes them. They are empty directories; Claude Code takes over
# one whose time is more than about a minute old (observed, 2.1.325-2.1.354),
# so ours stay empty too, and a marker beside them says they are ours.
LOCKS = (".oauth_refresh.lock", ".storage-write.lock")
MARKER = ".login-swap.lock-holder"
LOCK_WAIT = 10.0
PROBE = ["-p", "Reply with the single word: ok", "--model", "haiku", "--max-turns", "1",
         "--no-session-persistence", "--tools", "", "--strict-mcp-config",
         "--settings", '{"disableAllHooks":true}']


class Refused(Exception):
    def __init__(self, code, **detail):
        super().__init__(code)
        self.code, self.detail = code, detail


def day(ms):
    return None if ms is None else time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(ms / 1000))


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def read_login(path):
    """(raw bytes, refreshTokenExpiresAt in ms) of a login file; (None, None) when absent or unreadable."""
    try:
        raw = pooler.private_file(Path(path), limit=65536)
        end = json.loads(raw)["claudeAiOauth"]["refreshTokenExpiresAt"]
    except (OSError, ValueError, KeyError, TypeError):
        return None, None
    if type(end) not in (int, float) or not 0 < end < 2 ** 53:
        return None, None
    return raw, int(end)


def write_private(path, raw):
    """Atomically replace `path` with `raw`, private and durable."""
    path = Path(path)
    fd, temporary = tempfile.mkstemp(dir=path.parent, prefix=".login-swap-")
    try:
        with os.fdopen(fd, "wb") as out:
            out.write(raw)
            out.flush()
            os.fsync(out.fileno())
        os.chmod(temporary, 0o600)
        os.replace(temporary, path)
    except BaseException:
        Path(temporary).unlink(missing_ok=True)
        raise
    directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


def shred(path):
    path = Path(path)
    if path.is_file():
        try:
            with open(path, "r+b") as file:
                file.write(b"\0" * path.stat().st_size)
                file.flush()
                os.fsync(file.fileno())
        finally:
            path.unlink(missing_ok=True)


def find_slot(pool, name):
    found = []
    for account in pool["accounts"]:
        names = {account["slot"]}
        directory = account.get("configurationDirectory")
        if directory and len(Path(directory).parts) >= 2:
            folder = Path(directory).parts[-2]
            names |= {folder, folder.split(".")[0], folder.split(".")[0].removeprefix("login-")}
        if name in names:
            found.append(account)
    if len(found) != 1 or not found[0].get("configurationDirectory") \
            or not pooler.SLOT.fullmatch(found[0]["slot"]):
        raise Refused("unknown_slot")
    return found[0]


class Slot:
    def __init__(self, pool_path, name, *, home=None, run=subprocess.run, authenticate=pooler.auth_status,
                 clock=time.time, sleep=time.sleep, lock_wait=LOCK_WAIT, cut=None):
        self.pool = pooler.named(pooler.load_pool(pool_path))
        self.account = find_slot(self.pool, name)
        self.slot = self.account["slot"]
        self.config = Path(self.account["configurationDirectory"])
        self.login_file = self.config / ".credentials.json"
        self.previous_file = Path(self.pool["stateDirectory"]) / "login-swap" / f"{self.slot}.previous.json"
        self.home = home or str(Path.home())
        self.run, self.authenticate = run, authenticate
        self.clock, self.sleep, self.lock_wait = clock, sleep, lock_wait
        self.cut = cut or (lambda step: None)

    # -- evidence -------------------------------------------------------------

    def same_account(self, directory):
        auth = self.authenticate(self.pool["binary"], str(directory), self.home, self.home)
        if not pooler.first_party(auth):
            return "not_first_party"
        if auth.get("email") != self.account["email"]:
            return "other_account"
        return None

    def answers(self):
        env = {"HOME": self.home, "PATH": "/usr/bin:/bin", "CLAUDE_CONFIG_DIR": str(self.config),
               "DISABLE_AUTOUPDATER": "1", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1"}
        try:
            result = self.run([self.pool["binary"], *PROBE], env=env, cwd=self.home,
                              capture_output=True, timeout=120, check=False)
        except (OSError, subprocess.SubprocessError):
            return False
        return result.returncode == 0 and bool((result.stdout or b"").strip())

    @staticmethod
    def holds(raw, end, new_raw, new_end):
        """The slot holds the new login: its bytes, or a refresh of it (same sign-in end, to the millisecond)."""
        return raw is not None and (raw == new_raw or end == new_end)

    def checked(self, directory):
        """(new raw, new end, slot raw, slot end) once DIR's login may replace the slot's."""
        try:
            directory = Path(pooler.private_directory(os.path.abspath(directory)))
        except (OSError, ValueError):
            raise Refused("directory_not_private")
        accounts = [Path(a["configurationDirectory"]).resolve() for a in self.pool["accounts"]
                    if a.get("configurationDirectory")]
        if any(directory == a or a in directory.parents or directory in a.parents for a in accounts):
            raise Refused("not_a_separate_directory")
        new_raw, new_end = read_login(directory / ".credentials.json")
        if new_raw is None:
            # Also after a confirmed swap: the separate copy is gone by then.
            raise Refused("no_new_login")
        problem = self.same_account(directory)
        if problem:
            raise Refused(problem)
        raw, end = read_login(self.login_file)
        if self.holds(raw, end, new_raw, new_end):
            return new_raw, new_end, raw, end
        if end is None:
            raise Refused("slot_login_unreadable")
        if new_end <= end:
            raise Refused("not_later")
        return new_raw, new_end, raw, end

    def report(self, state, **extra):
        return {"slot": self.slot, "state": state, "currentEnd": day(read_login(self.login_file)[1]), **extra}

    # -- locks ----------------------------------------------------------------

    def lock_held(self, name, ours):
        try:
            age = int(self.clock() - os.lstat(self.config / name).st_mtime)
        except OSError:
            age = None
        return Refused("lock_held", lock=name, owner="login-swap" if ours else "other", ageSeconds=age)

    @contextlib.contextmanager
    def locked(self):
        """Hold Claude Code's two locks; released on every exit. A lock that exists is never touched."""
        marker = self.config / MARKER
        earlier = marker.exists()  # a run of this tool that did not get to release its locks
        taken = []
        write_private(marker, json.dumps({"pid": os.getpid()}).encode())
        try:
            for name in LOCKS:
                deadline = self.clock() + self.lock_wait
                while True:
                    try:
                        os.mkdir(self.config / name, 0o700)
                        taken.append((name, os.lstat(self.config / name).st_ino))
                        break
                    except FileExistsError:
                        if self.clock() >= deadline:
                            raise self.lock_held(name, earlier)
                        self.sleep(0.1)
            yield
        finally:
            self.release(taken)
            if len(taken) == len(LOCKS) or not earlier:
                if not any((self.config / name).exists() for name, _ in taken):
                    marker.unlink(missing_ok=True)

    def release(self, taken):
        for name, inode in reversed(taken):
            with contextlib.suppress(OSError):
                if os.lstat(self.config / name).st_ino == inode:
                    os.rmdir(self.config / name)

    # -- commands -------------------------------------------------------------

    def check(self, directory):
        new_raw, new_end, raw, end = self.checked(directory)
        state = "already_swapped" if self.holds(raw, end, new_raw, new_end) else "ready"
        return self.report(state, newEnd=day(new_end))

    def swap(self, directory):
        new_raw, new_end, raw, end = self.checked(directory)
        if not self.holds(raw, end, new_raw, new_end):
            self.cut("checked")
            with self.locked():
                self.cut("locked")
                if read_login(self.login_file)[0] != raw:
                    raise Refused("changed_underneath")
                self.previous_file.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
                write_private(self.previous_file, raw)
                self.cut("copied")
                if read_login(self.login_file)[0] != raw:
                    raise Refused("changed_underneath")
                write_private(self.login_file, new_raw)
                self.cut("replaced")
            self.cut("released")
        # Evidence, in order: the account, one real answer, then a fresh read after it.
        if self.same_account(self.config) or not self.answers():
            return self.report("unconfirmed", newEnd=day(new_end))
        self.cut("answered")
        raw_now, end_now = read_login(self.login_file)
        if not self.holds(raw_now, end_now, new_raw, new_end):
            return self.report("unconfirmed", newEnd=day(new_end))
        shred(Path(os.path.abspath(directory)) / ".credentials.json")
        return self.report("swapped", newEnd=day(new_end))

    def preflight(self):
        """Read-only: who depends on this slot, and who could take its sessions over."""
        now = int(self.clock())
        with contextlib.closing(pooler.database(self.pool, read_only=True)) as db:
            email = self.account["email"]
            mine = {
                "pinnedSessions": db.execute("SELECT COUNT(*) FROM pins WHERE email=?", (email,)).fetchone()[0],
                "consoles": db.execute("SELECT COUNT(*) FROM console_handoffs WHERE email=?",
                                       (email,)).fetchone()[0],
                "activeSessions": pooler.load(db, email, now),
            }
            others = []
            for account in self.pool["accounts"]:
                if account is self.account or not pooler.SLOT.fullmatch(account["slot"]):
                    continue
                limited = db.execute("SELECT 1 FROM limits WHERE email=? AND resets>?",
                                     (account["email"], now)).fetchone() is not None
                end = (read_login(Path(account["configurationDirectory"]) / ".credentials.json")[1]
                       if account.get("configurationDirectory") else None)
                others.append({"slot": account["slot"],
                               "state": ("unavailable" if not pooler.eligible(account, now, False)
                                         else "limited" if limited else "available"),
                               "headroomPercent": round(pooler.headroom(db, account["email"], now) * 100),
                               "loginEnd": day(end)})
        takers = [o for o in others if o["state"] == "available" and o["headroomPercent"] > 0 and o["loginEnd"]]
        return {**self.report("preflight"), **mine, "failover": bool(self.pool.get("failover", False)),
                "others": others, "takeoverSlots": len(takers)}


def main(argv=None):
    parser = argparse.ArgumentParser(prog="login-swap.py")
    parser.add_argument("command", choices=("preflight", "check", "swap"))
    parser.add_argument("pool")
    parser.add_argument("slot")
    parser.add_argument("directory", nargs="?")
    parser.add_argument("--confirm")
    args = parser.parse_args(argv)
    slot = None
    try:
        slot = Slot(args.pool, args.slot)
        if args.command == "preflight":
            result = slot.preflight()
        elif not args.directory:
            raise Refused("directory_required")
        elif args.command == "check":
            result = slot.check(args.directory)
        elif args.confirm != slot.slot:
            raise Refused("confirm_required")
        else:
            result = slot.swap(args.directory)
        print(json.dumps(result, sort_keys=True))
        return 2 if result["state"] == "unconfirmed" else 0
    except Refused as refusal:
        print(json.dumps({**({"slot": slot.slot} if slot else {}), "refused": refusal.code, **refusal.detail},
                         sort_keys=True))
        return 1
    except (OSError, ValueError, sqlite3.Error) as error:
        print(json.dumps({**({"slot": slot.slot} if slot else {}), "refused": "unreadable",
                          "error": type(error).__name__}, sort_keys=True))
        return 1


if __name__ == "__main__":
    sys.exit(main())
