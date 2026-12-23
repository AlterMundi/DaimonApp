#!/usr/bin/env python3
"""Renew one Claude pool slot's login by swapping only its login file.

    login-swap.py list    POOL
    login-swap.py status  POOL SLOT
    login-swap.py stage   POOL SLOT
    login-swap.py login   POOL SLOT
    login-swap.py promote POOL SLOT --confirm SLOT
    login-swap.py revert  POOL SLOT --confirm SLOT

SLOT is the pool's slot name, or the name of the slot's directory (`ai002`).

stage
  Creates a private staging directory for the slot, outside the slot, and,
  once a person has signed in there (`login`), verifies the staged login:
  first-party, the pool entry's account (compared, never printed), and an end
  later than the slot's current one. Nothing in the slot changes.

promote
  Replaces only the slot's `.credentials.json` with the staged login. It takes
  the two locks Claude Code itself takes around a refresh and a credential
  write (`.oauth_refresh.lock`, `.storage-write.lock`, mkdir locks in the slot
  directory), never steals them, keeps the slot's login as read under them,
  and replaces the file only if it is still exactly that login. Then it removes
  the staging copy (a second holder of the same refresh token would spend it),
  and succeeds only on positive evidence from the slot itself: the slot holds
  the staged end date, `claude auth status` there is first-party and the same
  account, and one real answer comes from the slot. Every step is recorded
  before the next, so running it again after a cut at any point finishes it.

revert
  Before the swap, drops the staging directory. After it, puts the kept login
  back, under the same locks, only while the slot still holds the promoted
  login (refreshed or not); it refuses a newer login, or one it cannot tell.
  Verified the same way. Running it again is harmless.

Every command is tied to the slot, account and directory recorded at `stage`,
and only one slot is renewed at a time. Output names slots, states, dates and
counts only: never a directory, account or token.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("claude_account_pool", HERE / "account-pool.py")
pooler = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(pooler)

# Claude Code's own locks around an OAuth refresh and a credential write, in
# the order it takes them (mkdir locks; observed with 2.1.325-2.1.354).
LOCKS = (".oauth_refresh.lock", ".storage-write.lock")
LOCK_OWNER = ".oauth_refresh.lock.owner"
LOCK_WAIT = 10.0
# A lock this tool may have left behind in a cut is removed only when it is
# ownerless and this old; Claude Code holds its own for seconds.
STALE_OWN_LOCK = 60
ACTIVE = ("staged", "verified", "backed_up", "replaced")
PROBE = ["-p", "Reply with the single word: ok", "--model", "haiku", "--max-turns", "1",
         "--no-session-persistence", "--tools", "", "--strict-mcp-config",
         "--settings", '{"disableAllHooks":true}']


class Refused(Exception):
    def __init__(self, code):
        super().__init__(code)
        self.code = code


def say(**value):
    print(json.dumps(value, sort_keys=True))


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


def fsync_directory(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def write_private(path, raw):
    """Atomically replace `path` with `raw`, private, durable."""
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
    fsync_directory(path.parent)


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


def process_start(pid):
    try:
        return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[19]
    except (OSError, IndexError):
        return None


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
    if len(found) != 1:
        raise Refused("unknown_slot" if not found else "ambiguous_slot")
    if not found[0].get("configurationDirectory") or not pooler.SLOT.fullmatch(found[0]["slot"]):
        raise Refused("unknown_slot")
    return found[0]


class Swap:
    def __init__(self, pool_path, name, *, home=None, run=subprocess.run, authenticate=pooler.auth_status,
                 clock=time.time, sleep=time.sleep, lock_wait=LOCK_WAIT, cut=None):
        self.pool = pooler.named(pooler.load_pool(pool_path))
        self.account = find_slot(self.pool, name)
        self.slot = self.account["slot"]
        self.config = Path(self.account["configurationDirectory"])
        self.login_file = self.config / ".credentials.json"
        self.root = Path(self.pool["stateDirectory"]) / "login-swap"
        self.folder = self.root / self.slot
        self.record_file = self.folder / "record.json"
        self.previous_file = self.folder / "previous.json"
        self.stage = self.folder / "stage"
        self.home = home or str(Path.home())
        self.run, self.authenticate = run, authenticate
        self.clock, self.sleep, self.lock_wait = clock, sleep, lock_wait
        self.cut = cut or (lambda step: None)

    # -- record -------------------------------------------------------------

    def identity(self):
        try:
            info = os.stat(self.config)
        except OSError:
            raise Refused("slot_directory_missing")
        return {"slot": self.slot, "directory": os.path.realpath(self.config), "device": info.st_dev,
                "inode": info.st_ino, "account": digest(self.account["email"].encode())}

    def record(self):
        try:
            return json.loads(pooler.private_file(self.record_file, limit=65536))
        except FileNotFoundError:
            return None
        except (OSError, ValueError):
            raise Refused("record_unreadable")

    def save(self, record):
        self.folder.mkdir(parents=True, exist_ok=True, mode=0o700)
        write_private(self.record_file, json.dumps(record, sort_keys=True).encode())

    def bound(self):
        """The current record, refused unless it is this slot, account and directory."""
        record = self.record()
        if record is None:
            raise Refused("not_staged")
        now, then = self.identity(), record["identity"]
        if now["account"] != then["account"]:
            raise Refused("account_changed")
        if any(now[key] != then[key] for key in ("slot", "directory", "device", "inode")):
            raise Refused("slot_changed")
        return record

    def others_active(self):
        if not self.root.is_dir():
            return False
        for folder in self.root.iterdir():
            if folder.name == self.slot:
                continue
            try:
                other = json.loads(pooler.private_file(folder / "record.json", limit=65536))
            except (OSError, ValueError):
                continue
            if other.get("state") in ACTIVE:
                return True
        return False

    # -- evidence -----------------------------------------------------------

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

    def staged_login(self, current_end):
        """The staged login's (raw, end) once it is first-party, the same account and ends later."""
        raw, end = read_login(self.stage / ".credentials.json")
        if raw is None:
            raise Refused("login_missing")
        problem = self.same_account(self.stage)
        if problem:
            raise Refused(problem)
        if current_end is None:
            raise Refused("slot_login_unreadable")
        if end <= current_end:
            raise Refused("not_later")
        return raw, end

    # -- locks --------------------------------------------------------------

    def take_locks(self, record):
        record["locks"] = {"pid": os.getpid(), "start": process_start(os.getpid()), "at": self.clock(),
                           "inodes": {}}
        self.save(record)
        for name in LOCKS:
            path = self.config / name
            deadline = self.clock() + self.lock_wait
            while True:
                try:
                    os.mkdir(path, 0o700)
                    break
                except FileExistsError:
                    if self.clock() >= deadline:
                        self.release_locks(record)
                        raise Refused("busy")
                    self.sleep(0.1)
            record["locks"]["inodes"][name] = os.stat(path).st_ino
            self.save(record)

    def release_locks(self, record):
        info = record.get("locks") or {}
        for name in reversed(LOCKS):
            path = self.config / name
            try:
                if os.stat(path).st_ino == info.get("inodes", {}).get(name):
                    os.rmdir(path)
            except OSError:
                pass
        record.pop("locks", None)
        self.save(record)

    def recover_locks(self, record):
        """Remove locks a cut run of this tool left; refuse while that run is alive."""
        info = record.get("locks")
        if not info:
            return
        if info.get("start") and process_start(info["pid"]) == info["start"]:
            raise Refused("in_progress")
        for name in LOCKS:
            path = self.config / name
            try:
                state = os.stat(path)
            except FileNotFoundError:
                continue
            ours = info.get("inodes", {}).get(name) == state.st_ino
            if not ours and name not in info.get("inodes", {}):
                ours = (not (self.config / LOCK_OWNER).exists() and state.st_mtime >= info["at"] - 1
                        and self.clock() - state.st_mtime > STALE_OWN_LOCK)
            if ours:
                os.rmdir(path)
        record.pop("locks", None)
        self.save(record)

    def under_locks(self, record, expected, write):
        """Run `write(raw_read_under_locks)` only while the slot still holds `expected`'s login."""
        self.take_locks(record)
        try:
            self.cut("locked")
            raw, end = read_login(self.login_file)
            if raw is None or not expected(raw, end):
                raise Refused("changed_underneath")
            write(raw, end)
        finally:
            self.release_locks(record)

    def replace_if_unchanged(self, raw_before, new_raw):
        """Replace the slot's login file only if it is still exactly `raw_before` (read just now)."""
        if read_login(self.login_file)[0] != raw_before:
            raise Refused("changed_underneath")
        write_private(self.login_file, new_raw)

    # -- commands -----------------------------------------------------------

    def report(self, record=None, **extra):
        record = record if record is not None else (self.record() or {})
        current = read_login(self.login_file)[1]
        return {"slot": self.slot, "state": record.get("state", "none"), "currentEnd": day(current),
                "stagedEnd": day(record.get("stagedEnd")), "previousEnd": day(record.get("previousEnd")),
                **extra}

    def status(self):
        return self.report()

    def stage_login(self):
        record = self.record()
        if record is not None and record.get("state") in ACTIVE:
            record = self.bound()
            if record["state"] in ("backed_up", "replaced"):
                raise Refused("promote_in_progress")
        else:
            if self.others_active():
                raise Refused("another_slot_active")
            if self.stage.exists():
                shred(self.stage / ".credentials.json")
                shutil.rmtree(self.stage)
            shred(self.previous_file)
            record = {"identity": self.identity(), "state": "staged", "stagedAt": int(self.clock())}
            self.save(record)
        self.stage.mkdir(mode=0o700, exist_ok=True)
        os.chmod(self.stage, 0o700)
        if read_login(self.stage / ".credentials.json")[0] is None:
            return self.report(record, login="awaiting")
        current = read_login(self.login_file)[1]
        _, end = self.staged_login(current)
        record.update(state="verified", stagedEnd=end)
        self.save(record)
        return self.report(record)

    def login(self):
        record = self.bound()
        if record["state"] not in ("staged", "verified"):
            raise Refused("not_staged")
        env = {"HOME": self.home, "PATH": "/usr/bin:/bin", "CLAUDE_CONFIG_DIR": str(self.stage),
               "DISABLE_AUTOUPDATER": "1"}
        self.run([self.pool["binary"], "auth", "login", "--claudeai"], env=env, cwd=self.home, check=False)
        return self.stage_login()

    def promote(self):
        record = self.bound()
        self.recover_locks(record)
        state = record["state"]
        if state == "promoted":
            return self.report(record)
        if state in ("cancelled", "reverted", "revert_unverified", "revert_overwritten"):
            raise Refused("not_staged")
        if state in ("staged", "verified"):
            raw_now, end_now = read_login(self.login_file)
            staged_raw, staged_end = self.staged_login(end_now)
            record["stagedEnd"] = staged_end

            def back_up_and_replace(raw, end):
                if raw != raw_now:
                    raise Refused("changed_underneath")
                write_private(self.previous_file, raw)
                record.update(state="backed_up", previousEnd=end, previousDigest=digest(raw),
                              stagedDigest=digest(staged_raw))
                self.save(record)
                self.cut("backed_up")
                self.replace_if_unchanged(raw, staged_raw)
                record["state"] = "replaced"
                self.save(record)
                self.cut("replaced")

            self.under_locks(record, lambda raw, end: end == end_now, back_up_and_replace)
            self.cut("released")
        elif state == "backed_up":
            # Cut after the kept copy was recorded: the swap happened or it did not.
            end_now = read_login(self.login_file)[1]
            if end_now == record["stagedEnd"]:
                record["state"] = "replaced"
                self.save(record)
            elif end_now == record["previousEnd"]:
                staged_raw, staged_end = read_login(self.stage / ".credentials.json")
                if staged_raw is None or staged_end != record["stagedEnd"]:
                    raise Refused("login_missing")

                def replace(raw, end):
                    if digest(raw) != record["previousDigest"]:
                        # The same old login, refreshed since: keep the fresher copy.
                        write_private(self.previous_file, raw)
                        record["previousDigest"] = digest(raw)
                        self.save(record)
                    self.replace_if_unchanged(raw, staged_raw)
                    record["state"] = "replaced"
                    self.save(record)
                    self.cut("replaced")

                self.under_locks(record, lambda raw, end: end == record["previousEnd"], replace)
            else:
                raise Refused("changed_underneath")
        # replaced, promoted, promoted_unverified, overwritten: drop the staging copy, then prove it.
        if self.stage.exists():
            shred(self.stage / ".credentials.json")
            shutil.rmtree(self.stage)
        self.cut("cleaned")
        record["state"] = self.verdict(record["stagedEnd"], "promoted")
        self.save(record)
        return self.report(record)

    def verdict(self, end, success):
        if read_login(self.login_file)[1] != end:
            return "overwritten"
        if self.same_account(self.config) or not self.answers():
            return success + "_unverified"
        return success

    def revert(self):
        record = self.bound()
        self.recover_locks(record)
        state = record["state"]
        end_now = read_login(self.login_file)[1]
        if state in ("staged", "verified") or (state == "backed_up" and end_now == record.get("previousEnd")):
            if self.stage.exists():
                shred(self.stage / ".credentials.json")
                shutil.rmtree(self.stage)
            record["state"] = "cancelled"
            self.save(record)
            return self.report(record)
        if state in ("cancelled", "reverted"):
            return self.report(record)
        previous_raw, previous_end = read_login(self.previous_file)
        if (previous_raw is None or previous_end != record["previousEnd"]
                or digest(previous_raw) != record["previousDigest"]):
            raise Refused("kept_login_unreadable")
        if end_now == record["stagedEnd"]:
            def put_back(raw, end):
                self.replace_if_unchanged(raw, previous_raw)
                record["state"] = "reverting"
                self.save(record)
                self.cut("put_back")

            self.under_locks(record, lambda raw, end: end == record["stagedEnd"], put_back)
        elif end_now != record["previousEnd"]:
            raise Refused("newer_login" if end_now is not None and end_now > record["stagedEnd"]
                          else "unknown_login")
        if self.stage.exists():
            shred(self.stage / ".credentials.json")
            shutil.rmtree(self.stage)
        record["state"] = self.verdict(record["previousEnd"], "reverted")
        if record["state"] == "overwritten":
            record["state"] = "revert_overwritten"
        self.save(record)
        return self.report(record)


def list_slots(pool_path):
    pool = pooler.named(pooler.load_pool(pool_path))
    rows, active = [], 0
    for account in pool["accounts"]:
        if not account.get("configurationDirectory") or not pooler.SLOT.fullmatch(account["slot"]):
            continue
        row = Swap(pool_path, account["slot"]).report()
        active += row["state"] in ACTIVE
        rows.append(row)
    return rows, {"count": len(rows), "active": active}


def main(argv=None):
    parser = argparse.ArgumentParser(prog="login-swap.py")
    parser.add_argument("command", choices=("list", "status", "stage", "login", "promote", "revert"))
    parser.add_argument("pool")
    parser.add_argument("slot", nargs="?")
    parser.add_argument("--confirm")
    args = parser.parse_args(argv)
    try:
        if args.command == "list":
            rows, totals = list_slots(args.pool)
            for row in rows:
                say(**row)
            say(**totals)
            return 0
        if not args.slot:
            raise Refused("slot_required")
        swap = Swap(args.pool, args.slot)
        if args.command in ("promote", "revert") and args.confirm != swap.slot:
            raise Refused("confirm_required")
        result = {"status": swap.status, "stage": swap.stage_login, "login": swap.login,
                  "promote": swap.promote, "revert": swap.revert}[args.command]()
        say(**result)
        return 0 if not result["state"].endswith(("_unverified", "overwritten")) else 2
    except Refused as refusal:
        slot = getattr(locals().get("swap"), "slot", None)
        say(**({"slot": slot} if slot else {}), refused=refusal.code)
        return 1
    except (OSError, ValueError) as error:
        say(refused="unreadable", error=type(error).__name__)
        return 1


if __name__ == "__main__":
    sys.exit(main())
