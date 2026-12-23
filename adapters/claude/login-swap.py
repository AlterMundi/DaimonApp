#!/usr/bin/env python3
"""Renew one Claude pool slot's login by swapping only its login file.

    login-swap.py list      POOL
    login-swap.py preflight POOL SLOT
    login-swap.py status    POOL SLOT
    login-swap.py stage     POOL SLOT
    login-swap.py login     POOL SLOT
    login-swap.py promote   POOL SLOT --confirm SLOT
    login-swap.py revert    POOL SLOT --confirm SLOT
    login-swap.py close     POOL SLOT --confirm SLOT

SLOT is the pool's slot name, or the name of the slot's directory (`ai002`).

preflight (read-only)
  Before anyone signs in: the slot's pinned sessions, consoles and active
  sessions, its login end, and the other slots that could take its sessions
  over (state, headroom). Signing in may itself end the slot's current login,
  so the risk starts at `login`, not at `promote`.

stage, login
  `stage` creates a private staging directory for the slot, outside it.
  `login` runs `claude auth login --claudeai` there, with its terminal output
  only in the private file `<stateDirectory>/login-swap/<slot>/login.txt`
  (0600; deleted when the login process ends), never in this tool's output.
  Then the staged login is verified: first-party, the pool entry's account
  (compared, never printed), and an end later than the slot's.

promote
  Replaces only the slot's `.credentials.json` with the staged login, under
  the two locks Claude Code itself takes around a refresh and a credential
  write (`.oauth_refresh.lock`, then `.storage-write.lock`), waited for and
  never taken from anyone. A lock of this tool is a directory made beside the
  lock with a random marker inside, recorded (inode and marker) before it is
  moved into place with a no-replace rename, so no lock of ours ever exists
  that the record does not name; nothing else is ever removed. The slot's login
  read under the locks is kept, and the file is replaced only if it is still
  exactly that login. Then the staging copy is deleted (two holders of one
  refresh token would spend it). `promoted` needs positive evidence, in this
  order: `claude auth status` in the slot is first-party and the same account,
  one real answer comes from the slot, and a fresh read of the slot's file
  after that answer is the staged login or a refresh of it. Each step is
  recorded before the next: running `promote` again after a cut anywhere
  finishes it, and on a finished promotion it checks again.

revert
  Before the swap, drops the staging directory. After it, puts the kept login
  back under the same locks, only while the slot still holds the promoted
  login (or a refresh of it); refuses a newer login or one it cannot tell.
  Verified the same way. The kept login may no longer be accepted by the
  provider (a new sign-in or a refresh may have ended it): revert is not a
  guaranteed way back.

close
  Ends a confirmed promotion or revert, checking it again first; only then is
  the kept login deleted. Until then the operation stays open, `stage` refuses
  to start another, and its two exits are `promote` (check again) and `revert`.

Every command is tied to the slot, account and directory recorded at `stage`,
one command runs at a time, and only one slot is renewed at a time. Output
names slots, states, dates and counts only: never a directory, account or token.
"""
import argparse
import ctypes
import errno
import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import secrets
import shlex
import shutil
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
# the order it takes them (mkdir locks; observed with 2.1.325-2.1.354).
LOCKS = (".oauth_refresh.lock", ".storage-write.lock")
LOCK_WAIT = 10.0
TEMP_PREFIX = ".login-swap-lock-"
SWAPPING = ("backed_up", "replaced", "promoted", "promoted_unverified", "overwritten", "reverting",
            "reverted", "revert_unverified", "revert_overwritten")
OPEN = ("staged", "verified") + SWAPPING
PROBE = ["-p", "Reply with the single word: ok", "--model", "haiku", "--max-turns", "1",
         "--no-session-persistence", "--tools", "", "--strict-mcp-config",
         "--settings", '{"disableAllHooks":true}']

_libc = ctypes.CDLL(None, use_errno=True)
AT_FDCWD, RENAME_NOREPLACE = -100, 1


class Refused(Exception):
    def __init__(self, code, **detail):
        super().__init__(code)
        self.code, self.detail = code, detail


def rename_noreplace(source, target):
    if _libc.renameat2(AT_FDCWD, os.fsencode(source), AT_FDCWD, os.fsencode(target), RENAME_NOREPLACE):
        number = ctypes.get_errno()
        raise OSError(number, os.strerror(number), str(target))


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
        self.login_output = self.folder / "login.txt"
        self.home = home or str(Path.home())
        self.run, self.authenticate = run, authenticate
        self.clock, self.sleep, self.lock_wait = clock, sleep, lock_wait
        self.cut = cut or (lambda step: None)

    # -- one command at a time ------------------------------------------------

    def exclusive(self, command):
        """Run `command` holding this slot's run lock (released by the kernel if the process dies)."""
        self.folder.mkdir(parents=True, exist_ok=True, mode=0o700)
        fd = os.open(self.folder / ".run", os.O_CREAT | os.O_RDWR, 0o600)
        try:
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise Refused("in_progress")
            return command()
        finally:
            os.close(fd)

    # -- record ---------------------------------------------------------------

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

    def others_open(self):
        if not self.root.is_dir():
            return False
        for folder in self.root.iterdir():
            if folder.name == self.slot:
                continue
            try:
                other = json.loads(pooler.private_file(folder / "record.json", limit=65536))
            except (OSError, ValueError):
                continue
            if other.get("state") in OPEN:
                return True
        return False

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

    def holds(self, raw, end, want_digest, want_end):
        """True when `raw` is the wanted login, or a refresh of it.

        A refresh rewrites the tokens but keeps the sign-in's
        refreshTokenExpiresAt, to the millisecond; another sign-in of the
        account has another end. So: the same bytes, or the same end."""
        return raw is not None and (digest(raw) == want_digest or end == want_end)

    def verdict(self, want_digest, want_end, success):
        """Evidence in order: account, a real answer, then a fresh read of the file after the answer."""
        if self.same_account(self.config):
            return success + "_unverified"
        if not self.answers():
            return success + "_unverified"
        self.cut("answered")
        raw, end = read_login(self.login_file)
        if not self.holds(raw, end, want_digest, want_end):
            return "overwritten" if success == "promoted" else "revert_overwritten"
        return success

    # -- locks ----------------------------------------------------------------

    def ours(self, path, entry):
        try:
            return os.lstat(path).st_ino == entry["inode"] and (Path(path) / entry["marker"]).is_file()
        except OSError:
            return False

    def take_locks(self, record):
        record.setdefault("locks", {})
        for name in LOCKS:
            deadline = self.clock() + self.lock_wait
            while True:
                marker = secrets.token_hex(8)
                temp = self.config / (TEMP_PREFIX + marker)
                os.mkdir(temp, 0o700)
                (temp / marker).touch(0o600)
                self.cut(f"made:{name}")
                record["locks"][name] = {"temp": temp.name, "marker": marker, "inode": os.lstat(temp).st_ino}
                self.save(record)
                self.cut(f"recorded:{name}")
                try:
                    rename_noreplace(temp, self.config / name)
                    break
                except OSError as error:
                    if error.errno not in (errno.EEXIST, errno.ENOTEMPTY):
                        raise
                self.remove_temp(temp, record["locks"].pop(name))
                self.save(record)
                if self.clock() >= deadline:
                    self.release_locks(record)
                    raise Refused("busy")
                self.sleep(0.1)
            self.cut(f"placed:{name}")

    def remove_temp(self, temp, entry):
        if self.ours(temp, entry):
            (Path(temp) / entry["marker"]).unlink(missing_ok=True)
            os.rmdir(temp)

    def release_locks(self, record):
        """Remove the locks the record names as ours, and nothing else."""
        locks = record.get("locks") or {}
        for name in reversed(LOCKS):
            entry = locks.get(name)
            if entry is None:
                continue
            lock, temp = self.config / name, self.config / entry["temp"]
            if self.ours(lock, entry):
                rename_noreplace(lock, temp)  # the lock disappears at once; then the marked directory goes
            self.remove_temp(temp, entry)
            locks.pop(name)
            self.save(record)
        record.pop("locks", None)
        self.save(record)

    def recover(self, record):
        """Locks a cut run left: the recorded ones are removed; a lock that is not ours is left alone."""
        self.release_locks(record)
        for path in self.config.glob(TEMP_PREFIX + "*"):
            marker = path.name[len(TEMP_PREFIX):]
            try:
                if {p.name for p in path.iterdir()} <= {marker}:
                    (path / marker).unlink(missing_ok=True)
                    os.rmdir(path)
            except OSError:
                pass

    def under_locks(self, record, expected, write):
        """Run `write(raw_read_under_locks)` only while the slot still holds `expected`'s login."""
        try:
            self.take_locks(record)
            self.cut("locked")
            raw, end = read_login(self.login_file)
            if raw is None or not expected(raw, end):
                raise Refused("changed_underneath")
            write(raw, end)
        finally:
            self.release_locks(record)
        self.cut("released")

    def replace_if_unchanged(self, raw_before, new_raw):
        """Replace the slot's login file only if it is still exactly `raw_before` (read just now)."""
        if read_login(self.login_file)[0] != raw_before:
            raise Refused("changed_underneath")
        write_private(self.login_file, new_raw)

    def drop_stage(self):
        if self.stage.exists():
            shred(self.stage / ".credentials.json")
            shutil.rmtree(self.stage)

    # -- commands -------------------------------------------------------------

    def report(self, record=None, **extra):
        record = record if record is not None else (self.record() or {})
        current = read_login(self.login_file)[1]
        return {"slot": self.slot, "state": record.get("state", "none"), "currentEnd": day(current),
                "stagedEnd": day(record.get("stagedEnd")), "previousEnd": day(record.get("previousEnd")),
                **extra}

    def status(self):
        return self.report()

    def preflight(self):
        """Read-only: who depends on this slot, and who could take its sessions over."""
        now = int(self.clock())
        db = pooler.database(self.pool, read_only=True)
        try:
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
                available = pooler.eligible(account, now, False)
                limited = db.execute("SELECT 1 FROM limits WHERE email=? AND resets>?",
                                     (account["email"], now)).fetchone() is not None
                room = pooler.headroom(db, account["email"], now)
                end = read_login(Path(account["configurationDirectory"]) / ".credentials.json")[1] \
                    if account.get("configurationDirectory") else None
                others.append({"slot": account["slot"], "headroomPercent": round(room * 100),
                               "state": "unavailable" if not available else "limited" if limited else "available",
                               "loginEnd": day(end)})
        finally:
            db.close()
        takers = [o for o in others if o["state"] == "available" and o["headroomPercent"] > 0
                  and o["loginEnd"] is not None]
        return {**self.report(), **mine, "failover": bool(self.pool.get("failover", False)),
                "others": others, "takeoverSlots": len(takers)}

    def stage_login(self):
        record = self.record()
        if record is not None and record.get("state") in SWAPPING:
            raise Refused("operation_open", exits=["promote", "revert"])
        if record is not None and record.get("state") in OPEN:
            record = self.bound()
        else:
            if self.others_open():
                raise Refused("another_slot_active")
            self.drop_stage()
            shred(self.previous_file)
            record = {"identity": self.identity(), "state": "staged", "stagedAt": int(self.clock())}
            self.save(record)
        self.stage.mkdir(mode=0o700, exist_ok=True)
        os.chmod(self.stage, 0o700)
        if read_login(self.stage / ".credentials.json")[0] is None:
            return self.report(record, login="awaiting")
        current = read_login(self.login_file)[1]
        raw, end = self.staged_login(current)
        record.update(state="verified", stagedEnd=end, stagedDigest=digest(raw))
        self.save(record)
        return self.report(record)

    def login(self):
        record = self.bound()
        if record["state"] not in ("staged", "verified"):
            raise Refused("not_staged")
        env = {"HOME": self.home, "PATH": "/usr/bin:/bin", "CLAUDE_CONFIG_DIR": str(self.stage),
               "DISABLE_AUTOUPDATER": "1"}
        fd = os.open(self.login_output, os.O_CREAT | os.O_TRUNC | os.O_WRONLY, 0o600)
        os.close(fd)
        os.chmod(self.login_output, 0o600)
        command = shlex.join([self.pool["binary"], "auth", "login", "--claudeai"])
        try:
            # The interactive login reads this terminal; everything it writes goes only to the private file.
            self.run(["script", "-q", "-f", "-c", command, str(self.login_output)], env=env, cwd=self.home,
                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False,
                     preexec_fn=lambda: os.umask(0o077))
        finally:
            shred(self.login_output)
        return self.stage_login()

    def promote(self):
        record = self.bound()
        self.recover(record)
        state = record["state"]
        if state in ("cancelled", "closed", "reverting", "reverted", "revert_unverified", "revert_overwritten"):
            raise Refused("not_staged" if state in ("cancelled", "closed") else "reverted")
        if state in ("staged", "verified"):
            raw_now, end_now = read_login(self.login_file)
            staged_raw, staged_end = self.staged_login(end_now)
            record.update(stagedEnd=staged_end, stagedDigest=digest(staged_raw))
            self.save(record)

            def back_up_and_replace(raw, end):
                if raw != raw_now:
                    raise Refused("changed_underneath")
                write_private(self.previous_file, raw)
                record.update(state="backed_up", previousEnd=end, previousDigest=digest(raw))
                self.save(record)
                self.cut("backed_up")
                self.replace_if_unchanged(raw, staged_raw)
                self.cut("swapped")
                record["state"] = "replaced"
                self.save(record)
                self.cut("replaced")

            self.under_locks(record, lambda raw, end: raw == raw_now, back_up_and_replace)
        elif state == "backed_up":
            # Cut after the kept copy was recorded: the swap happened or it did not.
            raw_now, end_now = read_login(self.login_file)
            if self.holds(raw_now, end_now, record["stagedDigest"], record["stagedEnd"]):
                record["state"] = "replaced"
                self.save(record)
            elif raw_now is not None and end_now == record["previousEnd"]:
                staged_raw, staged_end = read_login(self.stage / ".credentials.json")
                if staged_raw is None or digest(staged_raw) != record["stagedDigest"]:
                    raise Refused("login_missing")
                problem = self.same_account(self.stage)
                if problem:
                    raise Refused(problem)

                def replace(raw, end):
                    if digest(raw) != record["previousDigest"]:
                        # The same old login, refreshed since: keep the fresher copy.
                        write_private(self.previous_file, raw)
                        record["previousDigest"] = digest(raw)
                        self.save(record)
                    self.replace_if_unchanged(raw, staged_raw)
                    self.cut("swapped")
                    record["state"] = "replaced"
                    self.save(record)
                    self.cut("replaced")

                self.under_locks(record, lambda raw, end: end == record["previousEnd"], replace)
            else:
                raise Refused("changed_underneath")
        # replaced, or a promotion to check again: drop the staging copy, then prove it.
        self.drop_stage()
        self.cut("cleaned")
        record["state"] = self.verdict(record["stagedDigest"], record["stagedEnd"], "promoted")
        self.save(record)
        return self.report(record)

    def revert(self):
        record = self.bound()
        self.recover(record)
        state = record["state"]
        raw_now, end_now = read_login(self.login_file)
        if state == "closed":
            raise Refused("closed")
        if state == "cancelled":
            return self.report(record)
        if state in ("staged", "verified") or (state == "backed_up" and raw_now is not None
                                               and end_now == record.get("previousEnd")):
            self.drop_stage()
            shred(self.previous_file)
            record["state"] = "cancelled"
            self.save(record)
            return self.report(record)
        previous_raw, previous_end = read_login(self.previous_file)
        if (previous_raw is None or previous_end != record["previousEnd"]
                or digest(previous_raw) != record["previousDigest"]):
            raise Refused("kept_login_unreadable")
        if self.holds(raw_now, end_now, record["stagedDigest"], record["stagedEnd"]):
            def put_back(raw, end):
                self.replace_if_unchanged(raw, previous_raw)
                self.cut("put_back")
                record["state"] = "reverting"
                self.save(record)

            self.under_locks(record, lambda raw, end: self.holds(raw, end, record["stagedDigest"],
                                                                  record["stagedEnd"]), put_back)
        elif not self.holds(raw_now, end_now, record["previousDigest"], record["previousEnd"]):
            raise Refused("newer_login" if end_now is not None and end_now > record["stagedEnd"]
                          else "unknown_login")
        self.drop_stage()
        self.cut("cleaned")
        record["state"] = self.verdict(record["previousDigest"], record["previousEnd"], "reverted")
        self.save(record)
        return self.report(record)

    def close(self):
        record = self.bound()
        self.recover(record)
        state = record["state"]
        if state == "closed":
            return self.report(record)
        if state in ("promoted", "promoted_unverified", "overwritten"):
            state = self.verdict(record["stagedDigest"], record["stagedEnd"], "promoted")
        elif state in ("reverted", "revert_unverified", "revert_overwritten"):
            state = self.verdict(record["previousDigest"], record["previousEnd"], "reverted")
        else:
            raise Refused("not_confirmed")
        if state not in ("promoted", "reverted"):
            record["state"] = state
            self.save(record)
            raise Refused("not_confirmed", exits=["promote", "revert"])
        self.cut("confirmed")
        self.drop_stage()
        shred(self.previous_file)
        record["state"] = "closed"
        record["closedAs"] = state
        self.save(record)
        return self.report(record, closedAs=state)


def list_slots(pool_path):
    pool = pooler.named(pooler.load_pool(pool_path))
    rows, active = [], 0
    for account in pool["accounts"]:
        if not account.get("configurationDirectory") or not pooler.SLOT.fullmatch(account["slot"]):
            continue
        row = Swap(pool_path, account["slot"]).report()
        active += row["state"] in OPEN
        rows.append(row)
    return rows, {"count": len(rows), "open": active}


def main(argv=None):
    parser = argparse.ArgumentParser(prog="login-swap.py")
    parser.add_argument("command", choices=("list", "preflight", "status", "stage", "login", "promote",
                                            "revert", "close"))
    parser.add_argument("pool")
    parser.add_argument("slot", nargs="?")
    parser.add_argument("--confirm")
    args = parser.parse_args(argv)
    swap = None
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
        if args.command in ("promote", "revert", "close") and args.confirm != swap.slot:
            raise Refused("confirm_required")
        command = {"preflight": swap.preflight, "status": swap.status, "stage": swap.stage_login,
                   "login": swap.login, "promote": swap.promote, "revert": swap.revert,
                   "close": swap.close}[args.command]
        result = command() if args.command in ("preflight", "status") else swap.exclusive(command)
        say(**result)
        return 0 if result["state"] in ("none", "staged", "verified", "promoted", "reverted", "cancelled",
                                        "closed") else 2
    except Refused as refusal:
        say(**({"slot": swap.slot} if swap else {}), refused=refusal.code, **refusal.detail)
        return 1
    except (OSError, ValueError, sqlite3.Error) as error:
        say(**({"slot": swap.slot} if swap else {}), refused="unreadable", error=type(error).__name__)
        return 1


if __name__ == "__main__":
    sys.exit(main())
