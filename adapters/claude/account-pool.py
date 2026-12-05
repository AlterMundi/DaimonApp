"""Central Claude credential-pool broker for the SDK and resident Claude console.

One private pool file and one SQLite state file on the receiving host decide
which subscription slot a native Claude session uses. Credentials never leave
their slot directory: the broker only selects a slot, records observed usage
windows and, on owner opt-in, moves a session's transcript between slot
directories on the same host so the same native session resumes elsewhere.

Reports name slots, never accounts or credential material.
"""
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time
from uuid import UUID

WINDOWS = ("five_hour", "seven_day", "seven_day_opus", "seven_day_sonnet")
SLOT = re.compile(r"[a-z0-9][a-z0-9-]{0,31}")
ACCOUNT_FIELDS = {"email", "configurationDirectory", "expiresAt", "drainingAt", "slot"}
# Sessions touched within the short window count as live load on their slot.
ACTIVE_SECONDS = 5 * 3600


def private_directory(value):
    path = Path(value)
    if not path.is_absolute() or path.resolve(strict=True) != path:
        raise ValueError("Claude account directory must resolve directly")
    info = path.stat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError("Claude account directory must be private")
    return str(path)


def private_file(path, limit=16384):
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as file:
        info = os.fstat(file.fileno())
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                or info.st_mode & 0o077 or info.st_nlink != 1):
            raise ValueError("Claude account pool must be private")
        raw = file.read(limit + 1)
    if len(raw) > limit:
        raise ValueError("Claude account pool is too large")
    return raw


def load_pool(path):
    pool = json.loads(private_file(path))
    required = {"binary", "stateDirectory", "accounts"}
    if (not isinstance(pool, dict) or not required <= pool.keys()
            or not pool.keys() <= required | {"continuations", "failover"}
            or not Path(pool["binary"]).is_absolute()
            or not 1 <= len(pool["accounts"]) <= 32
            or pool.get("failover", False) not in (True, False)):
        raise ValueError("Invalid Claude account pool")
    pool["stateDirectory"] = private_directory(pool["stateDirectory"])
    seen_emails, seen_dirs, seen_slots = set(), set(), set()
    for index, account in enumerate(pool["accounts"]):
        if not isinstance(account, dict) or not {"email", "configurationDirectory"} <= account.keys() \
                or not account.keys() <= ACCOUNT_FIELDS:
            raise ValueError("Each Claude account needs a distinct credential location")
        email = account["email"]
        directory = account["configurationDirectory"]
        slot = account.setdefault("slot", f"slot-{index + 1}")
        if (not isinstance(email, str) or not re.fullmatch(r"[^\s@]+@[^\s@]+", email) or len(email) > 254
                or (directory is not None and (not isinstance(directory, str) or not Path(directory).is_absolute()))
                or not isinstance(slot, str) or not SLOT.fullmatch(slot)
                or email in seen_emails or directory in seen_dirs or slot in seen_slots):
            raise ValueError("Each Claude account needs a distinct credential location")
        for field in ("expiresAt", "drainingAt"):
            if field in account and (type(account[field]) is not int or account[field] <= 0):
                raise ValueError("Invalid Claude account lifetime")
        if account.get("drainingAt", 0) > account.get("expiresAt", float("inf")):
            raise ValueError("Claude account draining must precede expiry")
        seen_emails.add(email)
        seen_dirs.add(directory)
        seen_slots.add(slot)
    continuations = pool.get("continuations", {})
    if not isinstance(continuations, dict) or len(continuations) > 32:
        raise ValueError("Invalid Claude account continuations")
    for native, target in continuations.items():
        if (str(UUID(native)) != native or not isinstance(target, dict)
                or set(target) != {"email", "previousScope"}
                or target["email"] not in seen_emails
                or not re.fullmatch(r"[0-9a-f]{64}", str(target["previousScope"]))):
            raise ValueError("Invalid pinned Claude account continuation")
    return pool


def auth_status(binary, directory, home, workspace):
    env = {"HOME": home, "PATH": "/usr/bin:/bin", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1"}
    if directory is not None:
        try:
            env["CLAUDE_CONFIG_DIR"] = private_directory(directory)
        except (OSError, ValueError):
            return None
    try:
        result = subprocess.run([binary, "auth", "status"], cwd=workspace, env=env,
                                capture_output=True, check=True, timeout=8)
        auth = json.loads(result.stdout)
    except (OSError, ValueError, subprocess.SubprocessError):
        return None
    return auth if isinstance(auth, dict) else None


def first_party(auth):
    return (auth is not None and auth.get("loggedIn") is True and auth.get("authMethod") == "claude.ai"
            and auth.get("apiProvider") == "firstParty" and auth.get("apiKeySource") is None)


def verified(binary, account, home, workspace):
    auth = auth_status(binary, account["configurationDirectory"], home, workspace)
    return first_party(auth) and auth.get("email") == account["email"]


def database(pool):
    path = Path(pool["stateDirectory"]) / "rotation.sqlite3"
    fd = os.open(path, os.O_CREAT | os.O_NOFOLLOW | os.O_RDWR | os.O_NONBLOCK, 0o600)
    with os.fdopen(fd, "rb") as file:
        info = os.fstat(file.fileno())
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077
                or info.st_nlink != 1):
            raise ValueError("Invalid private Claude rotation state")
    db = sqlite3.connect(path, timeout=10, isolation_level=None)
    try:
        db.executescript("""
            CREATE TABLE IF NOT EXISTS cursor(singleton INTEGER PRIMARY KEY CHECK(singleton=1), email TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS pins(native TEXT PRIMARY KEY, email TEXT NOT NULL, config TEXT, binary TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS limits(email TEXT PRIMARY KEY, resets INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS usage(email TEXT NOT NULL, window TEXT NOT NULL, utilization REAL,
                resets INTEGER, status TEXT NOT NULL, observed INTEGER NOT NULL, PRIMARY KEY(email, window));
            CREATE TABLE IF NOT EXISTS activity(native TEXT PRIMARY KEY, email TEXT NOT NULL, last INTEGER NOT NULL,
                turns INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS transitions(id INTEGER PRIMARY KEY, native TEXT NOT NULL, origin TEXT NOT NULL,
                target TEXT NOT NULL, reason TEXT NOT NULL, at INTEGER NOT NULL);
        """)
    except Exception:
        db.close()
        raise
    return db


class Transaction:
    """One immediate transaction: every adapter on this host serializes here."""

    def __init__(self, pool):
        self.db = database(pool)

    def __enter__(self):
        self.db.execute("BEGIN IMMEDIATE")
        return self.db

    def __exit__(self, kind, *_):
        try:
            self.db.execute("ROLLBACK" if kind else "COMMIT")
        finally:
            self.db.close()


def headroom(db, email, now):
    """Remaining fraction of the tightest observed window; unknown windows count as free."""
    used = 0.0
    for window, utilization, resets, status in db.execute(
            "SELECT window, utilization, resets, status FROM usage WHERE email=?", (email,)):
        if resets is not None and resets <= now:
            continue  # The window has reset since this observation.
        if status == "rejected":
            used = max(used, 1.0)
        elif utilization is not None:
            used = max(used, float(utilization))
    return 1.0 - used


def load(db, email, now):
    return db.execute("SELECT COUNT(*) FROM activity WHERE email=? AND last>?",
                      (email, now - ACTIVE_SECONDS)).fetchone()[0]


def eligible(account, now, fresh):
    ends = account.get("expiresAt", float("inf"))
    if fresh:
        ends = min(ends, account.get("drainingAt", float("inf")))
    return ends > now


def ranked(db, pool, now, exclude=(), fresh=True):
    """Eligible slots, best first: most headroom, then least live load, then rotation order."""
    accounts = pool["accounts"]
    keys = [a["email"] for a in accounts]
    previous = db.execute("SELECT email FROM cursor WHERE singleton=1").fetchone()
    start = (keys.index(previous[0]) + 1) % len(keys) if previous and previous[0] in keys else 0
    order = {email: (i - start) % len(keys) for i, email in enumerate(keys)}
    limits = dict(db.execute("SELECT email,resets FROM limits WHERE resets>?", (now,)))
    candidates, resets = [], []
    for account in accounts:
        email = account["email"]
        if email in exclude or not eligible(account, now, fresh):
            continue
        if email in limits:
            resets.append(limits[email])
            continue
        room = headroom(db, email, now)
        if room <= 0:
            continue
        candidates.append((-round(room, 2), load(db, email, now), order[email], account))
    candidates.sort(key=lambda item: item[:3])
    return [item[3] for item in candidates], resets


def touch(db, native, email, now):
    db.execute("""INSERT INTO activity(native,email,last,turns) VALUES(?,?,?,1)
                  ON CONFLICT(native) DO UPDATE SET email=excluded.email,last=excluded.last,turns=activity.turns+1""",
               (native, email, now))


def config_root(directory, home):
    return Path(directory) if directory is not None else Path(home) / ".claude"


def transcript_paths(root, workspace, native):
    project = Path(root) / "projects" / re.sub(r"[^A-Za-z0-9-]", "-", workspace)
    return project, project / f"{native}.jsonl", project / native


def owned_regular(path):
    info = path.lstat()
    return (stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid() and info.st_nlink == 1
            and not info.st_mode & 0o077 and info.st_size > 0)


def digest(path, size=None):
    value = hashlib.sha256()
    with open(path, "rb") as file:
        remaining = size
        while remaining is None or remaining > 0:
            chunk = file.read(1 << 20 if remaining is None else min(1 << 20, remaining))
            if not chunk:
                break
            value.update(chunk)
            if remaining is not None:
                remaining -= len(chunk)
    return value.hexdigest()


class HistoryConflict(Exception):
    pass


def copy_private(source, target):
    target.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    fd, temporary = tempfile.mkstemp(dir=target.parent, prefix=".pool-")
    try:
        with os.fdopen(fd, "wb") as out, open(source, "rb") as src:
            shutil.copyfileobj(src, out, 1 << 20)
            out.flush()
            os.fsync(out.fileno())
        os.chmod(temporary, 0o600)
        if digest(temporary) != digest(source):
            raise HistoryConflict("Native transcript changed while it was copied")
        os.replace(temporary, target)
    except BaseException:
        Path(temporary).unlink(missing_ok=True)
        raise


def export_session(source_root, target_root, workspace, native):
    """Copy one native session's local history into another slot on this host.

    The source stays intact. A target copy is replaced only when it is an
    earlier prefix of the same transcript, as after a previous handoff.
    """
    _, source, source_dir = transcript_paths(source_root, workspace, native)
    _, target, target_dir = transcript_paths(target_root, workspace, native)
    if source.resolve(strict=True) != source or not owned_regular(source):
        raise HistoryConflict("Native transcript is not a private regular file")
    if target.exists() or target.is_symlink():
        if target.is_symlink() or not owned_regular(target):
            raise HistoryConflict("Unexpected native transcript in the target slot")
        size = target.stat().st_size
        if size > source.stat().st_size or digest(target) != digest(source, size):
            raise HistoryConflict("The target slot holds a diverged native transcript")
    copy_private(source, target)
    if source_dir.is_dir() and not source_dir.is_symlink():
        for path in sorted(source_dir.rglob("*")):
            if path.is_symlink():
                raise HistoryConflict("Native session directory contains a link")
            destination = target_dir / path.relative_to(source_dir)
            if path.is_dir():
                destination.mkdir(parents=True, exist_ok=True, mode=0o700)
            elif path.is_file():
                copy_private(path, destination)
    return digest(target)


def named(pool):
    """Give every account its slot name; unnamed slots are numbered by position."""
    for index, account in enumerate(pool["accounts"]):
        account.setdefault("slot", f"slot-{index + 1}")
    return pool


def account_result(account, binary, **extra):
    return {"email": account["email"], "configurationDirectory": account["configurationDirectory"],
            "binary": binary, "slot": account["slot"], **extra}


def select_account(pool, *, home, workspace, native, resumed, original, scope=None, now=None,
                   authenticate=verified, allowHandoff=True):
    if str(UUID(native)) != native:
        raise ValueError("Invalid Claude session identity")
    now = int(time.time()) if now is None else now
    accounts = {a["email"]: a for a in named(pool)["accounts"]}
    with Transaction(pool) as db:
        pin = db.execute("SELECT email,config,binary FROM pins WHERE native=?", (native,)).fetchone()
        if pin is None and resumed:
            # The legacy session already chose this identity before pooling.
            pin = original["email"], original["configurationDirectory"], original["binary"]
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
            if account["configurationDirectory"] is None:
                return {"reason": "claude_continuation_history_unverified"}
            try:
                _, path, _ = transcript_paths(private_directory(account["configurationDirectory"]), workspace, native)
                if path.resolve(strict=True) != path or not owned_regular(path):
                    return {"reason": "claude_continuation_history_unverified"}
            except (OSError, ValueError):
                return {"reason": "claude_continuation_history_unverified"}
            if not authenticate(pool["binary"], account, home, workspace):
                return {"reason": "claude_pinned_subscription_unavailable"}
            db.execute("INSERT INTO pins VALUES(?,?,?,?) ON CONFLICT(native) DO UPDATE SET email=excluded.email,config=excluded.config,binary=excluded.binary",
                       (native, account["email"], account["configurationDirectory"], pool["binary"]))
            touch(db, native, account["email"], now)
            return account_result(account, pool["binary"], previousScope=scope)
        if pin is not None:
            email, config, binary = pin
            account = accounts.get(email)
            effective = {"email": email, "configurationDirectory": config}
            if account and account.get("expiresAt", float("inf")) > now and email not in limits \
                    and authenticate(binary, effective, home, workspace):
                # Persist legacy identity too. A later profile edit cannot move it.
                db.execute("INSERT OR IGNORE INTO pins VALUES(?,?,?,?)", (native, *pin))
                touch(db, native, email, now)
                return {**effective, "binary": binary, "slot": account["slot"]}
            result = {"reason": "claude_pinned_subscription_unavailable"}
            if email in limits:
                result["resetsAt"] = limits[email]
            if pool.get("failover") and allowHandoff and resumed:
                # A legacy binding becomes an explicit pin so its handoff can commit.
                db.execute("INSERT OR IGNORE INTO pins VALUES(?,?,?,?)", (native, *pin))
                # Offer, without committing, the best other slot. The worker
                # first proves the retained scope against the pinned identity.
                for target in ranked(db, pool, now, exclude={email})[0]:
                    if authenticate(pool["binary"], target, home, workspace):
                        result["handoff"] = {
                            "from": {"email": email, "configurationDirectory": config, "binary": binary,
                                     "slot": account["slot"] if account else None},
                            "to": account_result(target, pool["binary"]),
                        }
                        break
            return result

        candidates, resets = ranked(db, pool, now)
        for account in candidates:
            if not authenticate(pool["binary"], account, home, workspace):
                continue
            db.execute("INSERT INTO pins VALUES(?,?,?,?)", (native, account["email"], account["configurationDirectory"], pool["binary"]))
            db.execute("INSERT INTO cursor VALUES(1,?) ON CONFLICT(singleton) DO UPDATE SET email=excluded.email",
                       (account["email"],))
            touch(db, native, account["email"], now)
            return account_result(account, pool["binary"])
        result = {"reason": "claude_subscription_pool_unavailable"}
        if resets:
            result["resetsAt"] = min(resets)
        return result


def hand_off(pool, *, home, workspace, native, origin, target, reason="quota", now=None, authenticate=verified):
    """Commit an offered handoff: copy the history, then move the pin, atomically per host."""
    if str(UUID(native)) != native:
        raise ValueError("Invalid Claude session identity")
    now = int(time.time()) if now is None else now
    accounts = {a["email"]: a for a in named(pool)["accounts"]}
    account = accounts.get(target)
    if not pool.get("failover") or account is None or target == origin:
        return {"reason": "claude_pinned_subscription_unavailable"}
    with Transaction(pool) as db:
        pin = db.execute("SELECT email,config FROM pins WHERE native=?", (native,)).fetchone()
        if pin is None or pin[0] != origin:
            # Only an exact still-current binding may move; a race already moved it.
            return {"reason": "claude_pinned_subscription_unavailable"}
        if (not eligible(account, now, fresh=True)
                or db.execute("SELECT 1 FROM limits WHERE email=? AND resets>?", (target, now)).fetchone()
                or headroom(db, target, now) <= 0
                or not authenticate(pool["binary"], account, home, workspace)):
            return {"reason": "claude_pinned_subscription_unavailable"}
        try:
            source_root = config_root(pin[1], home)
            target_root = config_root(account["configurationDirectory"], home)
            export_session(source_root, target_root, workspace, native)
        except (OSError, ValueError, HistoryConflict):
            return {"reason": "claude_continuation_history_unverified"}
        db.execute("UPDATE pins SET email=?, config=?, binary=? WHERE native=?",
                   (target, account["configurationDirectory"], pool["binary"], native))
        origin_slot = accounts[origin]["slot"] if origin in accounts else "retired"
        db.execute("INSERT INTO transitions(native,origin,target,reason,at) VALUES(?,?,?,?,?)",
                   (native, origin_slot, account["slot"], reason if reason in {"quota", "expired", "auth"} else "quota", now))
        touch(db, native, target, now)
        return account_result(account, pool["binary"], handedOff=True)


def record_limit(pool, native, resets_at):
    # A rejection without a proven reset cannot invent one.
    if type(resets_at) is not int or resets_at <= int(time.time()):
        return
    with Transaction(pool) as db:
        db.execute("""
            INSERT INTO limits SELECT email, ? FROM pins WHERE native=?
            ON CONFLICT(email) DO UPDATE SET resets=MAX(limits.resets, excluded.resets)
        """, (resets_at, native))


def record_usage(pool, native, observations, now=None):
    """Store provider-reported window usage for the slot bound to this session."""
    now = int(time.time()) if now is None else now
    rows = []
    for item in observations if isinstance(observations, list) else []:
        if not isinstance(item, dict) or item.get("window") not in WINDOWS \
                or item.get("status") not in ("allowed", "allowed_warning", "rejected"):
            continue
        utilization = item.get("utilization")
        if utilization is not None and (type(utilization) not in (int, float) or not 0 <= utilization <= 10):
            utilization = None
        resets = item.get("resetsAt")
        if resets is not None and (type(resets) is not int or resets <= 0):
            resets = None
        rows.append((item["window"], utilization, resets, item["status"]))
    if not rows or str(UUID(native)) != native:
        return
    with Transaction(pool) as db:
        pin = db.execute("SELECT email FROM pins WHERE native=?", (native,)).fetchone()
        if pin is None:
            return
        for window, utilization, resets, status in rows[-32:]:
            db.execute("""INSERT INTO usage VALUES(?,?,?,?,?,?) ON CONFLICT(email, window) DO UPDATE SET
                          utilization=excluded.utilization, resets=excluded.resets, status=excluded.status,
                          observed=excluded.observed""", (pin[0], window, utilization, resets, status, now))
            if status == "rejected" and resets is not None and resets > now:
                db.execute("""INSERT INTO limits VALUES(?,?) ON CONFLICT(email)
                              DO UPDATE SET resets=MAX(limits.resets, excluded.resets)""", (pin[0], resets))


def report(pool, *, now=None, verify=False, home=None, authenticate=auth_status):
    """Per-slot usage and state. Contains slot names only, never accounts."""
    now = int(time.time()) if now is None else now
    home = home or str(Path.home())
    named(pool)
    slots = []
    with closing(database(pool)) as db:
        limits = dict(db.execute("SELECT email,resets FROM limits WHERE resets>?", (now,)))
        for account in pool["accounts"]:
            email = account["email"]
            windows = {}
            for window, utilization, resets, status, observed in db.execute(
                    "SELECT window,utilization,resets,status,observed FROM usage WHERE email=?", (email,)):
                if resets is not None and resets <= now:
                    continue
                windows[window] = {"utilization": utilization, "resetsAt": resets, "status": status,
                                   "observedAt": observed}
            if account.get("expiresAt", float("inf")) <= now:
                state = "expired"
            elif account.get("drainingAt", float("inf")) <= now:
                state = "draining"
            elif email in limits or headroom(db, email, now) <= 0:
                state = "limited"
            else:
                state = "available"
            entry = {
                "slot": account["slot"], "state": state, "windows": windows,
                "headroom": round(headroom(db, email, now), 3),
                "pinnedSessions": db.execute("SELECT COUNT(*) FROM pins WHERE email=?", (email,)).fetchone()[0],
                "activeSessions": load(db, email, now),
                "turns": db.execute("SELECT COALESCE(SUM(turns),0) FROM activity WHERE email=?", (email,)).fetchone()[0],
            }
            if email in limits:
                entry["limitedUntil"] = limits[email]
            for field in ("drainingAt", "expiresAt"):
                if field in account:
                    entry[field] = account[field]
            if verify:
                auth = authenticate(pool["binary"], account["configurationDirectory"], home, home)
                entry["login"] = ("valid" if first_party(auth) and auth.get("email") == email
                                  else "other_account" if first_party(auth) else "missing")
                if auth and auth.get("subscriptionType"):
                    entry["plan"] = auth["subscriptionType"]
                if entry["login"] != "valid" and state == "available":
                    entry["state"] = "login_required"
            slots.append(entry)
        transitions = [dict(zip(("origin", "target", "reason", "at"), row)) for row in db.execute(
            "SELECT origin,target,reason,at FROM transitions ORDER BY id DESC LIMIT 20")]
    return {"observedAt": now, "failover": pool.get("failover", False), "slots": slots,
            "recentTransitions": transitions}


def session_status(pool, native, email=None, now=None):
    """Slot and provider-observed windows for one pinned native session.

    Read-only. Names the slot, never the account: the caller learns only
    whether the pinned account is the one its own profile selects.
    """
    if str(UUID(native)) != native:
        raise ValueError("Invalid Claude session identity")
    now = int(time.time()) if now is None else now
    accounts = {a["email"]: a for a in named(pool)["accounts"]}
    with closing(database(pool)) as db:
        pin = db.execute("SELECT email,config FROM pins WHERE native=?", (native,)).fetchone()
        if pin is None or pin[0] not in accounts:
            return {}
        windows = {}
        windows = current_windows(db, pin[0], now)
    return {"slot": accounts[pin[0]]["slot"], "configurationDirectory": pin[1],
            "sameAccount": email == pin[0], "windows": windows}


def current_windows(db, email, now):
    windows = {}
    for window, utilization, resets, status, observed in db.execute(
            "SELECT window,utilization,resets,status,observed FROM usage WHERE email=?", (email,)):
        if window not in ("five_hour", "seven_day") or resets is None or resets <= now:
            continue
        windows[window] = {"utilization": utilization, "resetsAt": resets, "status": status,
                           "observedAt": observed}
    return windows


def config_status(pool, directory, email=None, now=None):
    """The slot whose credentials live in this configuration directory, read-only."""
    now = int(time.time()) if now is None else now
    for account in named(pool)["accounts"]:
        if account["configurationDirectory"] == directory:
            with closing(database(pool)) as db:
                windows = current_windows(db, account["email"], now)
            return {"slot": account["slot"], "sameAccount": email == account["email"], "windows": windows}
    return {}


def prepare_slot(pool_path, slot, root=None):
    """Create a private empty slot directory for a one-time interactive login."""
    if not SLOT.fullmatch(slot):
        raise ValueError("Invalid slot name")
    pool = load_pool(pool_path)
    if any(a["slot"] == slot for a in pool["accounts"]):
        raise ValueError("Slot already enrolled")
    base = Path(root or Path(pool_path).parent) / slot / "config"
    base.mkdir(parents=True, exist_ok=True, mode=0o700)
    for path in (base.parent, base):
        os.chmod(path, 0o700)
    return {"slot": slot, "configurationDirectory": str(base)}


def enroll(pool_path, slot, directory, *, home=None, expires_at=None, authenticate=auth_status):
    """Add a logged-in slot to the private pool file; the account is read, never printed."""
    pool = load_pool(pool_path)
    home = home or str(Path.home())
    directory = private_directory(directory)
    auth = authenticate(pool["binary"], directory, home, home)
    if not first_party(auth) or not isinstance(auth.get("email"), str):
        return {"slot": slot, "enrolled": False, "reason": "login_missing"}
    raw = json.loads(private_file(pool_path))
    entries = raw["accounts"]
    if any(a.get("slot") == slot or a["email"] == auth["email"] or a["configurationDirectory"] == directory
           for a in entries):
        return {"slot": slot, "enrolled": False, "reason": "already_enrolled"}
    entry = {"slot": slot, "email": auth["email"], "configurationDirectory": directory}
    if expires_at is not None:
        entry["expiresAt"] = int(expires_at)
    raw["accounts"] = entries + [entry]
    path = Path(pool_path)
    fd, temporary = tempfile.mkstemp(dir=path.parent, prefix=".pool-")
    try:
        with os.fdopen(fd, "w") as out:
            json.dump(raw, out, indent=1)
            out.flush()
            os.fsync(out.fileno())
        os.chmod(temporary, 0o600)
        load_pool(temporary)
        os.replace(temporary, path)
    except BaseException:
        Path(temporary).unlink(missing_ok=True)
        raise
    return {"slot": slot, "enrolled": True, "plan": auth.get("subscriptionType")}


def main(argv):
    if len(argv) >= 3 and argv[1] in {"report", "prepare-slot", "enroll"}:
        operation, path = argv[1], argv[2]
        if operation == "report":
            print(json.dumps(report(load_pool(path), verify="--verify" in argv[3:]), indent=1))
        elif operation == "prepare-slot":
            print(json.dumps(prepare_slot(path, argv[3])))
        else:
            print(json.dumps(enroll(path, argv[3], argv[4])))
        return
    operation, path = argv[1:]
    request = json.load(sys.stdin)
    pool = load_pool(path)
    if operation == "select":
        print(json.dumps(select_account(pool, **request)))
    elif operation == "handoff":
        print(json.dumps(hand_off(pool, **request)))
    elif operation == "limit":
        record_limit(pool, request["native"], request["resetsAt"])
    elif operation == "observe":
        record_usage(pool, request["native"], request.get("observations"))
    elif operation == "session":
        print(json.dumps(session_status(pool, request["native"], request.get("email"))))
    elif operation == "config":
        print(json.dumps(config_status(pool, request["configurationDirectory"], request.get("email"))))
    else:
        raise ValueError("Unknown Claude pool operation")


if __name__ == "__main__":
    main(sys.argv)
