"""Shared subscription allocator for the SDK and resident Claude console."""
from contextlib import closing
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import subprocess
import sys
import time
from uuid import UUID


def private_directory(value):
    path = Path(value)
    if not path.is_absolute() or path.resolve(strict=True) != path:
        raise ValueError("Claude account directory must resolve directly")
    info = path.stat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError("Claude account directory must be private")
    return str(path)


def load_pool(path):
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as file:
        info = os.fstat(file.fileno())
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                or info.st_mode & 0o077 or info.st_nlink != 1):
            raise ValueError("Claude account pool must be private")
        raw = file.read(16385)
    if len(raw) > 16384:
        raise ValueError("Claude account pool is too large")
    pool = json.loads(raw)
    required = {"binary", "stateDirectory", "accounts"}
    if (not required <= pool.keys() or not pool.keys() <= required | {"continuations"}
            or not Path(pool["binary"]).is_absolute()
            or not 1 <= len(pool["accounts"]) <= 16):
        raise ValueError("Invalid Claude account pool")
    pool["stateDirectory"] = private_directory(pool["stateDirectory"])
    seen_emails, seen_dirs = set(), set()
    for account in pool["accounts"]:
        email = account["email"]
        directory = account["configurationDirectory"]
        if (not {"email", "configurationDirectory"} <= account.keys()
                or not account.keys() <= {"email", "configurationDirectory", "expiresAt", "drainingAt"}
                or not re.fullmatch(r"[^\s@]+@[^\s@]+", email) or len(email) > 254
                or (directory is not None and not Path(directory).is_absolute())
                or email in seen_emails or directory in seen_dirs):
            raise ValueError("Each Claude account needs a distinct credential location")
        for field in ("expiresAt", "drainingAt"):
            if field in account and (type(account[field]) is not int or account[field] <= 0):
                raise ValueError("Invalid Claude account lifetime")
        if account.get("drainingAt", 0) > account.get("expiresAt", float("inf")):
            raise ValueError("Claude account draining must precede expiry")
        seen_emails.add(email)
        seen_dirs.add(directory)
    continuations = pool.get("continuations", {})
    if not isinstance(continuations, dict) or len(continuations) > 32:
        raise ValueError("Invalid Claude account continuations")
    for native, target in continuations.items():
        if (str(UUID(native)) != native or set(target) != {"email", "previousScope"}
                or target["email"] not in seen_emails
                or not re.fullmatch(r"[0-9a-f]{64}", target["previousScope"])):
            raise ValueError("Invalid pinned Claude account continuation")
    return pool


def verified(binary, account, home, workspace):
    env = {"HOME": home, "PATH": "/usr/bin:/bin", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1"}
    directory = account["configurationDirectory"]
    if directory is not None:
        try:
            env["CLAUDE_CONFIG_DIR"] = private_directory(directory)
        except (OSError, ValueError):
            return False
    try:
        result = subprocess.run([binary, "auth", "status"], cwd=workspace, env=env,
                                capture_output=True, check=True, timeout=4)
        auth = json.loads(result.stdout)
    except (OSError, ValueError, subprocess.SubprocessError):
        return False
    return (auth.get("loggedIn") is True and auth.get("email") == account["email"]
            and auth.get("authMethod") == "claude.ai" and auth.get("apiProvider") == "firstParty"
            and auth.get("apiKeySource") is None)


def database(pool):
    path = Path(pool["stateDirectory"]) / "rotation.sqlite3"
    fd = os.open(path, os.O_CREAT | os.O_NOFOLLOW | os.O_RDWR | os.O_NONBLOCK, 0o600)
    with os.fdopen(fd, "rb") as file:
        info = os.fstat(file.fileno())
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077
                or info.st_nlink != 1):
            raise ValueError("Invalid private Claude rotation state")
    db = sqlite3.connect(path, timeout=5)
    try:
        db.executescript("""
            CREATE TABLE IF NOT EXISTS cursor(singleton INTEGER PRIMARY KEY CHECK(singleton=1), email TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS pins(native TEXT PRIMARY KEY, email TEXT NOT NULL, config TEXT, binary TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS limits(email TEXT PRIMARY KEY, resets INTEGER NOT NULL);
        """)
    except Exception:
        db.close()
        raise
    return db


def select_account(pool, *, home, workspace, native, resumed, original, scope=None, now=None, authenticate=verified):
    if str(UUID(native)) != native:
        raise ValueError("Invalid Claude session identity")
    now = int(time.time()) if now is None else now
    accounts = {a["email"]: a for a in pool["accounts"]}
    with closing(database(pool)) as db, db:
        # Reserve the cursor and session pin together, even across both adapters.
        db.execute("BEGIN IMMEDIATE")
        pin = db.execute("SELECT email,config,binary FROM pins WHERE native=?", (native,)).fetchone()
        if pin is None and resumed:
            # The legacy session already chose this identity before pooling.
            email, config, binary = original["email"], original["configurationDirectory"], original["binary"]
            pin = email, config, binary
        limits = dict(db.execute("SELECT email,resets FROM limits WHERE resets>?", (now,)))
        # Owner-selected moves are exact native bindings. The active writer
        # must have retired and its local transcript must already be staged
        # under the destination account before the owning profile adds one.
        move = pool.get("continuations", {}).get(native) if resumed else None
        if move is not None and move["previousScope"] == scope:
            account = accounts[move["email"]]
            if account.get("expiresAt", float("inf")) <= now:
                return {"reason": "claude_pinned_subscription_unavailable"}
            if account["email"] in limits:
                return {"reason": "claude_pinned_subscription_unavailable", "resetsAt": limits[account["email"]]}
            directory = account["configurationDirectory"]
            if directory is None:
                return {"reason": "claude_continuation_history_unverified"}
            try:
                project = re.sub(r"[^A-Za-z0-9-]", "-", workspace)
                path = Path(private_directory(directory)) / "projects" / project / f"{native}.jsonl"
                info = path.lstat()
                if (path.resolve(strict=True) != path or not stat.S_ISREG(info.st_mode)
                        or info.st_uid != os.getuid() or info.st_mode & 0o077
                        or info.st_nlink != 1 or not info.st_size):
                    return {"reason": "claude_continuation_history_unverified"}
            except (OSError, ValueError):
                return {"reason": "claude_continuation_history_unverified"}
            if not authenticate(pool["binary"], account, home, workspace):
                return {"reason": "claude_pinned_subscription_unavailable"}
            db.execute("INSERT INTO pins VALUES(?,?,?,?) ON CONFLICT(native) DO UPDATE SET email=excluded.email,config=excluded.config,binary=excluded.binary",
                       (native, account["email"], account["configurationDirectory"], pool["binary"]))
            return {"email": account["email"], "configurationDirectory": account["configurationDirectory"],
                    "binary": pool["binary"], "previousScope": scope}
        if pin is not None:
            email, config, binary = pin
            account = accounts.get(email)
            if not account or account.get("expiresAt", float("inf")) <= now:
                return {"reason": "claude_pinned_subscription_unavailable"}
            effective = {"email": email, "configurationDirectory": config}
            if (email in limits or not authenticate(binary, effective, home, workspace)):
                result = {"reason": "claude_pinned_subscription_unavailable"}
                if email in limits:
                    result["resetsAt"] = limits[email]
                return result
            # Persist legacy identity too. A later profile edit cannot move it.
            db.execute("INSERT OR IGNORE INTO pins VALUES(?,?,?,?)", (native, *pin))
            return {**effective, "binary": binary}

        previous = db.execute("SELECT email FROM cursor WHERE singleton=1").fetchone()
        keys = list(accounts)
        start = (keys.index(previous[0]) + 1) % len(keys) if previous and previous[0] in accounts else 0
        resets = []
        for email in keys[start:] + keys[:start]:
            account = accounts[email]
            if min(account.get("expiresAt", float("inf")), account.get("drainingAt", float("inf"))) <= now:
                continue
            if email in limits:
                resets.append(limits[email])
                continue
            binary = pool["binary"]
            if not authenticate(binary, account, home, workspace):
                continue
            config = account["configurationDirectory"]
            db.execute("INSERT INTO pins VALUES(?,?,?,?)", (native, email, config, binary))
            db.execute("INSERT INTO cursor VALUES(1,?) ON CONFLICT(singleton) DO UPDATE SET email=excluded.email", (email,))
            return {"email": email, "configurationDirectory": config, "binary": binary}
        result = {"reason": "claude_subscription_pool_unavailable"}
        if resets:
            result["resetsAt"] = min(resets)
        return result


def record_limit(pool, native, resets_at):
    # A rejection without a proven reset cannot invent one.
    if type(resets_at) is not int or resets_at <= int(time.time()):
        return
    with closing(database(pool)) as db, db:
        db.execute("""
            INSERT INTO limits SELECT email, ? FROM pins WHERE native=?
            ON CONFLICT(email) DO UPDATE SET resets=MAX(limits.resets, excluded.resets)
        """, (resets_at, native))


if __name__ == "__main__":
    operation, path = sys.argv[1:]
    request = json.load(sys.stdin)
    pool = load_pool(path)
    if operation == "select":
        print(json.dumps(select_account(pool, **request)))
    elif operation == "limit":
        record_limit(pool, request["native"], request["resetsAt"])
    else:
        raise ValueError("Unknown Claude pool operation")
