"""Central Claude credential-pool broker for the SDK and resident Claude console.

One private pool file and one SQLite state file on the receiving host decide
which subscription slot a native Claude session uses. Credentials never leave
their slot directory: the broker only selects a slot, records observed usage
windows and, on owner opt-in, moves a session's transcript between slot
directories on the same host so the same native session resumes elsewhere.

Reports name slots, never accounts or credential material.
"""
import calendar
from contextlib import closing
from datetime import datetime
import hashlib
import json
import mmap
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
from uuid import UUID, uuid4

WINDOWS = ("five_hour", "seven_day", "seven_day_opus", "seven_day_sonnet")
# The same windows in the provider's unified rate-limit headers.
UNIFIED = "anthropic-ratelimit-unified-"
HEADER_WINDOWS = {"5h": "five_hour", "7d": "seven_day", "7d_opus": "seven_day_opus", "7d_sonnet": "seven_day_sonnet"}
SLOT = re.compile(r"[a-z0-9][a-z0-9-]{0,31}")
ACCOUNT_FIELDS = {"email", "configurationDirectory", "expiresAt", "drainingAt", "slot"}
# The account-independent profile every slot receives. A slot's login
# (.credentials.json), its account record (.claude.json), history and the
# provider-synced organization content are never part of it.
PROFILE_FILES = ("settings.json", "plugins/installed_plugins.json", "plugins/known_marketplaces.json")
PROFILE_TREES = ("plugins/cache", "plugins/marketplaces")
# Account-local sources Claude would add to a session; sync-profile moves them
# aside so a slot cannot add instructions, agents, commands or skills.
PROFILE_EXTRAS = ("CLAUDE.md", "agents", "commands", "hooks", "output-styles", ".mcp.json")
PROVIDER_SKILLS = {"synced", ".trash"}
# Sessions touched within the short window count as live load on their slot.
ACTIVE_SECONDS = 5 * 3600
# Floating floor (docs/claude-credential-pool.md#floating-above-the-floor).
# Every slot should keep more than this headroom (percent of its tightest
# window). Sessions spread to slots above it; only when no slot is above it
# does the pool spend the reserve below it, still most headroom first.
FLOAT_FLOOR = 20
# In the reserve (no slot above the floor), and when leaving a slot at the
# floor, a session moves only to a slot with at least this many more points of
# projected headroom, so two slots near the floor never trade a session back
# and forth.
RESERVE_STEP = 5
# A proxied session can change seats at its next request, so its projection
# looks only this far ahead (minutes). A console moves at turn boundaries and
# looks BOUNDARY_MINUTES ahead.
PROXY_HORIZON_MINUTES = 5
# Consecutive burn observations closer than this are not stored: the proxy
# observes every request, and eight samples a second apart give no rate.
BURN_SAMPLE_SECONDS = 60
BURN_SAMPLES = 16
# The key of pool-wide records (the reserve alert); never a session key.
POOL_KEY = "pool"
JOURNAL_SCHEMA = "claude-pool-journal/v1"
# Early (headroom) moves. A session moves before its slot is exhausted when its
# headroom is at most the larger of the floor and the usage the slot is
# expected to burn before the session's next turn boundary.
PROACTIVE_FLOOR = FLOAT_FLOOR
PROACTIVE_CEILING = 90
# Expected minutes until a session's next turn boundary, where it can move again.
BOUNDARY_MINUTES = 20
# Each running subagent adds this share of the observed burn to the projection.
SUBAGENT_SCALE = .1
# Consecutive observations further apart than this do not give a burn rate.
BURN_WINDOW_SECONDS = 3600
# A session does not move early again within this interval.
PROACTIVE_INTERVAL_SECONDS = 15 * 60
# The one quota decision the broker emits for a session whose pinned slot
# cannot serve it. Gateway and both workers consume this document; its schema
# changes only with a new version.
DECISION_SCHEMA = "claude-pool-decision/v1"
# A slot whose latest provider reading is older than this, or that was never
# observed, has unknown capacity: a decision marks it for verification.
FRESH_READING_SECONDS = 15 * 60
# Candidate verdicts, in the order a decision prefers them.
VERDICTS = ("viable", "unverified", "invalid_login", "limited", "expired")
# Durable transfer journal. A move is recorded before the writer retires; each
# later step advances the same row, so a crash at any step is visible and the
# next decision starts from the exact state the pin and transcripts show.
# The transcript copy and the pin move are one host transaction (`committed`).
TRANSFER_STEPS = ("decided", "writer_retired", "committed", "resumed")
TRANSFER_ENDS = ("refused", "interrupted")
# Pool breaker (docs/claude-credential-pool.md#pool-breaker). A session the
# loop guard judged stuck or repeating is never moved to another seat (a valid
# loop is); its current seat keeps serving it. Spend and volume raise alerts and never
# stop a session; only sustained request velocity holds it. Every bound is
# per session and owner-configurable in the pool file's "breaker" object.
BREAKER_DEFAULTS = {
    # Consecutive automatic continuations (Stop-hook feedback, native /goal or
    # Gateway goal rounds) after which a seat move is refused.
    "continuations": 3,
    # Turns started without a human message after which a seat move is refused.
    "turns": 8,
    # Model requests per minute; above it the session is held.
    "perMinute": 60,
    # Alert (escalated tier): model requests or weighted tokens since the last
    # human message (input, cache writes and output in full, cache reads at
    # one tenth). Resolved by the next human message or the owner's release.
    "requests": 300,
    "tokens": 25_000_000,
    # Alert (first tier): requests or weighted tokens within the alert window
    # (and since the last human message). It resolves by itself once the
    # window falls below half of both.
    "alertRequests": 60,
    "alertTokens": 5_000_000,
    "alertWindow": 600,
    # Seconds after a human message in which the first tier never opens (and an
    # open one resolves as "human_recent"): the turn a human just asked for,
    # subagents included, is legitimate work. After it, the window counts from
    # the end of the grace, so that burst is never counted against them.
    "humanGrace": 900,
    # Loop-aware pinning (docs/claude-credential-pool.md#pool-breaker): only a
    # session the loop guard judged stuck or repeating keeps its seat; a valid
    # loop changes seats like any session. False restores the counters above
    # (`continuations`, `turns`) as the rule for keeping a seat.
    "loopAware": True,
}
# Breaker keys that are switches, not bounds.
BREAKER_FLAGS = {"loopAware"}
# The loop guard's verdicts on a session (human-waiting-hook.py pool_loop_verdict).
LOOP_VERDICTS = ("stuck", "valid")
BREAKER_HELD = "claude_pool_session_held"
FAILOVER_REFUSED = "claude_pool_failover_refused"
BREAKER_ALERT_SCHEMA = "claude-pool-breaker-alert/v1"
# Text that starts a turn without a human: Claude Code's Stop-hook feedback
# (which also carries native /goal continuations) and Gateway goal rounds.
CONTINUATION_PREFIXES = ("Stop hook feedback", "Stop hook blocking error", "[Gateway goal, round")
# Other turns Claude Code starts by itself (a finished background task).
AUTOMATIC_PREFIXES = ("<task-notification>",)
# Console commands and interruptions are neither a human message nor a continuation.
COMMAND_PREFIXES = ("<command-", "<local-command", "[Request interrupted")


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
            or not pool.keys() <= required | {"breaker", "breakerAlerts", "continuations", "failover",
                                              "profileDirectory", "proactiveMoves"}
            or not Path(pool.get("breakerAlerts", "/")).is_absolute()
            or pool.get("proactiveMoves", False) not in (True, False)
            or not Path(pool["binary"]).is_absolute()
            or not Path(pool.get("profileDirectory", "/")).is_absolute()
            or not 1 <= len(pool["accounts"]) <= 32
            or pool.get("failover", False) not in (True, False)):
        raise ValueError("Invalid Claude account pool")
    breaker = pool.get("breaker", {})
    if (not isinstance(breaker, dict) or not breaker.keys() <= BREAKER_DEFAULTS.keys()
            or any(type(value) is not bool if key in BREAKER_FLAGS else (type(value) is not int or value < 1)
                   for key, value in breaker.items())):
        raise ValueError("Invalid Claude pool breaker")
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
    # Owner continuations were retired: an entry still in a pool file is
    # ignored (journaled once as leftover configuration), never chosen by.
    pool["leftoverConfiguration"] = ["continuations"] if "continuations" in pool else []
    pool.pop("continuations", None)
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


def database(pool, read_only=False):
    path = Path(pool["stateDirectory"]) / "rotation.sqlite3"
    flags = os.O_RDONLY if read_only else os.O_CREAT | os.O_RDWR
    fd = os.open(path, flags | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600)
    with os.fdopen(fd, "rb") as file:
        info = os.fstat(file.fileno())
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077
                or info.st_nlink != 1):
            raise ValueError("Invalid private Claude rotation state")
    if read_only:
        return sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, timeout=10, isolation_level=None)
    db = sqlite3.connect(path, timeout=10, isolation_level=None)
    try:
        db.executescript("""
            CREATE TABLE IF NOT EXISTS cursor(singleton INTEGER PRIMARY KEY CHECK(singleton=1), email TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS pins(native TEXT PRIMARY KEY, email TEXT NOT NULL, config TEXT, binary TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS limits(email TEXT PRIMARY KEY, resets INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS exclusions(id INTEGER PRIMARY KEY AUTOINCREMENT, email TEXT NOT NULL,
                cause TEXT NOT NULL, until INTEGER NOT NULL, at INTEGER NOT NULL, facts TEXT NOT NULL,
                corrected INTEGER, reading TEXT NOT NULL, UNIQUE(email, cause, reading));
            CREATE TABLE IF NOT EXISTS usage(email TEXT NOT NULL, window TEXT NOT NULL, utilization REAL,
                resets INTEGER, status TEXT NOT NULL, observed INTEGER NOT NULL, PRIMARY KEY(email, window));
            CREATE TABLE IF NOT EXISTS activity(native TEXT PRIMARY KEY, email TEXT NOT NULL, last INTEGER NOT NULL,
                turns INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS transitions(id INTEGER PRIMARY KEY, native TEXT NOT NULL, origin TEXT NOT NULL,
                target TEXT NOT NULL, reason TEXT NOT NULL, at INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS usage_history(email TEXT NOT NULL, window TEXT NOT NULL,
                utilization REAL NOT NULL, resets INTEGER, observed INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS console_handoffs(
                native TEXT PRIMARY KEY, transition INTEGER NOT NULL, profile_scope TEXT NOT NULL,
                previous_scope TEXT NOT NULL, email TEXT NOT NULL, config TEXT, binary TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS decisions(native TEXT NOT NULL, revision INTEGER NOT NULL,
                doc TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY(native, revision));
            CREATE TABLE IF NOT EXISTS limit_hits(email TEXT NOT NULL, resets INTEGER NOT NULL, window TEXT,
                at INTEGER NOT NULL, PRIMARY KEY(email, resets));
            CREATE TABLE IF NOT EXISTS leases(key TEXT PRIMARY KEY, email TEXT NOT NULL, last INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS transfers(id INTEGER PRIMARY KEY, native TEXT NOT NULL,
                decision INTEGER, origin TEXT NOT NULL, target TEXT NOT NULL, step TEXT NOT NULL,
                detail TEXT, transition INTEGER, started INTEGER NOT NULL, updated INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS breaker(key TEXT PRIMARY KEY, streak INTEGER NOT NULL DEFAULT 0,
                turns INTEGER NOT NULL DEFAULT 0, requests INTEGER NOT NULL DEFAULT 0,
                tokens INTEGER NOT NULL DEFAULT 0, fingerprint TEXT, human_at INTEGER,
                held_at INTEGER, held_reason TEXT, slot TEXT, context TEXT, reset_at INTEGER,
                updated INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS breaker_open(key TEXT NOT NULL, tier TEXT NOT NULL, opened INTEGER NOT NULL,
                PRIMARY KEY(key, tier));
            CREATE TABLE IF NOT EXISTS breaker_origins(key TEXT NOT NULL, digest TEXT NOT NULL, origin TEXT NOT NULL,
                at INTEGER NOT NULL, PRIMARY KEY(key, digest));
            CREATE TABLE IF NOT EXISTS breaker_cursor(singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                delivered INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS breaker_requests(key TEXT NOT NULL, at INTEGER NOT NULL,
                requests INTEGER NOT NULL, tokens INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS breaker_alerts(id INTEGER PRIMARY KEY, key TEXT NOT NULL,
                tier TEXT NOT NULL, hold INTEGER NOT NULL, state TEXT NOT NULL, reason TEXT NOT NULL,
                detail TEXT NOT NULL, at INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS breaker_loops(key TEXT PRIMARY KEY, verdict TEXT NOT NULL, decision TEXT,
                at INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS journal(id INTEGER PRIMARY KEY, at INTEGER NOT NULL, kind TEXT NOT NULL,
                key TEXT, origin TEXT, target TEXT, detail TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS session_scopes(native TEXT PRIMARY KEY, scope TEXT NOT NULL,
                email TEXT NOT NULL, config TEXT, transition INTEGER, at INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS move_blocks(native TEXT PRIMARY KEY, reason TEXT NOT NULL,
                since INTEGER NOT NULL, last INTEGER NOT NULL);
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


# A slot whose paid use was consumed is out until the plan window of that reading
# resets. Where it names none (`overage` is no window of the plan, and its reset
# says nothing of the plan's quota) every window of the plan has to pass.
PAID_USE_SECONDS = 7 * 86400
# A refusal Claude reported without a reset time counts this long after it was
# observed. Then the slot is offered again: held originals are redelivered on
# their own schedule and select again without any model call, so such a wait
# ends by itself, and a slot still refusing is observed again by its next turn.
UNDATED_REJECTION_SECONDS = 3600


def headroom(db, email, now):
    """Remaining fraction of the tightest observed window; unknown windows count as free."""
    used = 0.0
    for window, utilization, resets, status, observed in db.execute(
            "SELECT window, utilization, resets, status, observed FROM usage WHERE email=?", (email,)):
        if resets is not None and resets <= now:
            continue  # The window has reset since this observation.
        if status == "rejected" and resets is None and observed + UNDATED_REJECTION_SECONDS <= now:
            continue  # An undated refusal is checked again (UNDATED_REJECTION_SECONDS).
        if status == "rejected":
            used = max(used, 1.0)
        elif utilization is not None:
            used = max(used, float(utilization))
    return 1.0 - used


def burn(db, email, now):
    """Observed usage per minute (fraction) of the slot's fastest window, from consecutive observations."""
    fastest = 0.0
    for window in WINDOWS:
        latest = db.execute("""SELECT utilization, resets, observed FROM usage_history
                               WHERE email=? AND window=? AND observed>? ORDER BY observed DESC LIMIT 1""",
                            (email, window, now - BURN_WINDOW_SECONDS)).fetchone()
        if latest is None:
            continue
        later, reset, at = latest
        previous = db.execute("""SELECT utilization, resets, observed FROM usage_history
                                 WHERE email=? AND window=? AND observed>? AND observed<=?
                                 ORDER BY observed DESC LIMIT 1""",
                              (email, window, now - BURN_WINDOW_SECONDS, at - 60)).fetchone()
        if previous is None:
            continue
        earlier, previous_reset, before = previous
        if reset != previous_reset or later < earlier:
            continue  # A reset or too close a pair says nothing about the rate.
        fastest = max(fastest, (later - earlier) / ((at - before) / 60))
    return fastest


def projected(db, email, now, minutes, agents=0):
    """Headroom percent this slot is expected to keep `minutes` ahead.

    The slot's observed burn (every session on it, subagents included) is
    scaled up by the running subagents of the session being placed: each adds
    SUBAGENT_SCALE of that burn, since its requests land on the same slot.
    """
    scale = 1 + SUBAGENT_SCALE * max(0, int(agents))
    return 100 * (headroom(db, email, now) - burn(db, email, now) * minutes * scale)


def journal(db, kind, now, *, key=None, origin=None, target=None, **detail):
    """One pool journal entry: slot names, session keys and numbers only."""
    db.execute("INSERT INTO journal(at,kind,key,origin,target,detail) VALUES(?,?,?,?,?,?)",
               (now, kind, key, origin, target, json.dumps(detail, sort_keys=True)))
    db.execute("DELETE FROM journal WHERE at<?", (now - 30 * 86400,))


def float_move(db, pinned, candidates, now, *, minutes, agents=0, per_slot=None):
    """(target account, kind, detail) when a session should leave its slot, else None.

    `floor`: the pinned slot's projected headroom is at or below FLOAT_FLOOR and
    another slot stays above it. `reserve`: no slot stays above the floor and
    another slot keeps RESERVE_STEP more points than the pinned one. Above the
    floor a session never moves for headroom alone.
    """
    mine = projected(db, pinned, now, minutes, agents)
    if mine > FLOAT_FLOOR:
        return None
    options = []
    for account in candidates:
        if account["email"] == pinned:
            continue
        theirs = projected(db, account["email"], now, minutes, agents)
        if theirs - mine >= RESERVE_STEP:
            crowded = per_slot is not None and load(db, account["email"], now) >= per_slot
            options.append((theirs <= FLOAT_FLOOR, crowded, -theirs, account, theirs))
    if not options:
        return None
    reserve, _, _, account, theirs = min(options, key=lambda item: item[:3])
    return account, "reserve" if reserve else "floor", {"originHeadroom": round(mine, 1),
                                                         "targetHeadroom": round(theirs, 1),
                                                         "agents": int(agents), "floor": FLOAT_FLOOR}


def floor_watch(db, pool, now):
    """Open the pool's reserve alert when every usable slot is at or below the floor; resolve it after.

    Reads current headroom (not a projection), so the alert means the pool is
    really below the floor. The change is journaled once each way.
    """
    levels = {}
    for account in named(pool)["accounts"]:
        if eligible(account, now, fresh=False):
            levels[account["slot"]] = round(100 * headroom(db, account["email"], now), 1)
    if not levels:
        return None
    reserve = all(value <= FLOAT_FLOOR for value in levels.values())
    opened = db.execute("SELECT opened FROM breaker_open WHERE key=? AND tier='reserve'", (POOL_KEY,)).fetchone()
    if reserve and opened is None:
        db.execute("INSERT INTO breaker_open VALUES(?,?,?)", (POOL_KEY, "reserve", now))
        detail = {"floor": FLOAT_FLOOR, **levels}
        db.execute("""INSERT INTO breaker_alerts(key,tier,hold,state,reason,detail,at)
                      VALUES(?,'reserve',?,'open','all_slots_at_floor',?,?)""",
                   (POOL_KEY, now, json.dumps(detail, sort_keys=True), now))
        journal(db, "reserve_entered", now, **detail)
    elif not reserve and opened is not None:
        resolve_alert(db, POOL_KEY, "reserve", "slot_above_floor", now)
        journal(db, "reserve_left", now, floor=FLOAT_FLOOR, **levels)
    return reserve


def proactive_threshold(db, email, now, agents=0):
    """Headroom percent at or below which a session on this slot moves early."""
    projected = 100 * burn(db, email, now) * BOUNDARY_MINUTES * (1 + SUBAGENT_SCALE * max(0, int(agents)))
    return min(PROACTIVE_CEILING, max(PROACTIVE_FLOOR, projected))


def others(db, email, native, now):
    """Sessions other than this one active on the slot in the last five hours."""
    return db.execute("SELECT COUNT(*) FROM activity WHERE email=? AND last>? AND native!=?",
                      (email, now - ACTIVE_SECONDS, native)).fetchone()[0]


def recently_moved(db, native, now, reason):
    return db.execute("SELECT 1 FROM transitions WHERE native=? AND reason=? AND at>?",
                      (native, reason, now - PROACTIVE_INTERVAL_SECONDS)).fetchone() is not None


def recently_moved_early(db, native, now):
    return db.execute("SELECT 1 FROM transitions WHERE native=? AND reason='headroom' AND at>?",
                      (native, now - PROACTIVE_INTERVAL_SECONDS)).fetchone() is not None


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
        # Spread load: rank by headroom left after the usage this slot is
        # already burning would consume before the next boundary.
        score = room - burn(db, email, now) * BOUNDARY_MINUTES
        candidates.append((-round(score, 2), load(db, email, now), order[email], account))
    candidates.sort(key=lambda item: item[:3])
    return [item[3] for item in candidates], resets


def keep_seat(pool, native, current, now=None):
    """The session stays on the slot it is on, if it is in at this moment: an
    early move that waits or did not commit. One that is out since is not
    handed back; nothing is moved or counted for it."""
    now = int(time.time()) if now is None else now
    with Transaction(pool) as db:
        account = next((a for a in pool["accounts"] if a["email"] == current["email"]), None)
        limited = db.execute("SELECT resets FROM limits WHERE email=? AND resets>?", (current["email"], now)).fetchone()
        if account is None or limited or account.get("expiresAt", float("inf")) <= now:
            return {"reason": "claude_pinned_subscription_unavailable", **({"resetsAt": limited[0]} if limited else {})}
        touch(db, native, current["email"], now)
    return current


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


# A copy of a history written to within this time may still have its writer.
WRITER_QUIET_SECONDS = 10 * 60


def open_files():
    """The files that processes of this user hold open. None when the process
    table cannot be read even for this process: it proves nothing."""
    try:
        if not any(Path(f"/proc/{os.getpid()}/fd").iterdir()):
            return None
    except OSError:
        return None
    found = set()
    for fd in Path("/proc").glob("[0-9]*/fd/*"):
        try:
            found.add(os.readlink(fd))
        except OSError:
            continue
    return found


def open_elsewhere(path):
    """Whether a process of this user holds this file open, or that is unknown."""
    found = open_files()
    return found is None or os.path.realpath(path) in found


def set_aside(path, now):
    """Move a file or directory aside under a free `.diverged-` name; never delete it."""
    stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime(now))
    for n in range(1000):
        aside = path.with_name(f"{path.name}.diverged-{stamp}" + (f"-{n}" if n else ""))
        if not (aside.exists() or aside.is_symlink()):
            path.rename(aside)
            return aside
    raise HistoryConflict("No free name to set a diverged native transcript aside")


def export_session(source_root, target_root, workspace, native, *, unpinned_target=False, now=None):
    """Copy one native session's local history into another slot on this host.

    The source stays intact. A target copy is replaced when it is an earlier
    prefix of the same transcript, as after a previous handoff. One that
    diverges (a copy left by a process that was cut mid-line) is set aside
    under a `.diverged-` name and the history copied, only where the caller
    proved the session is not pinned to the target (`unpinned_target`) and no
    writer could still be active on it: nobody holds it open and nothing
    wrote it for WRITER_QUIET_SECONDS. Otherwise it is refused.

    A file of the session's directory (a subagent's transcript) that holds
    anything the source does not is set aside too, whatever its transcript
    was: `remove_copies` may have taken that one and left this.
    """
    now = int(time.time()) if now is None else now
    _, source, source_dir = transcript_paths(source_root, workspace, native)
    _, target, target_dir = transcript_paths(target_root, workspace, native)
    if source.resolve(strict=True) != source or not owned_regular(source):
        raise HistoryConflict("Native transcript is not a private regular file")
    if target.exists() or target.is_symlink():
        if target.is_symlink() or not owned_regular(target):
            raise HistoryConflict("Unexpected native transcript in the target slot")
        size = target.stat().st_size
        if size > source.stat().st_size or digest(target) != digest(source, size):
            if (not unpinned_target or now - target.stat().st_mtime < WRITER_QUIET_SECONDS
                    or open_elsewhere(target)):
                raise HistoryConflict("The target slot holds a diverged native transcript")
            set_aside(target, now)
            if target_dir.is_dir() and not target_dir.is_symlink():
                set_aside(target_dir, now)
    copy_private(source, target)
    if source_dir.is_dir() and not source_dir.is_symlink():
        for path in sorted(source_dir.rglob("*")):
            if path.is_symlink():
                raise HistoryConflict("Native session directory contains a link")
            destination = target_dir / path.relative_to(source_dir)
            if path.is_dir():
                destination.mkdir(parents=True, exist_ok=True, mode=0o700)
            elif path.is_file():
                if destination.is_file() and digest(destination) != digest(path, destination.stat().st_size):
                    set_aside(destination, now)
                copy_private(path, destination)
    return digest(target)


# A copy written to within this time is not removed.
COPY_QUIET_SECONDS = 86400


def session_copies(roots, native):
    """{path under projects/: its copies, one per slot at most} for every file
    of one session: its transcript and its session directory. Nothing under a
    `.diverged-` name, no link and nothing reached through one. No tool-results:
    the history names those by the full path of the slot that wrote them."""
    found = {}
    for root in roots:
        projects = root / "projects"
        for path in (*projects.glob(f"*/{native}.jsonl"), *projects.glob(f"*/{native}/**/*")):
            name = path.relative_to(projects)
            try:
                info = path.lstat()
                if (stat.S_ISREG(info.st_mode) and info.st_size > 0 and ".diverged-" not in str(name)
                        and "tool-results" not in name.parts and path.resolve(strict=True) == path):
                    found.setdefault(name, []).append(path)
            except OSError:
                continue
    return found


def remove_copies(pool, *, now=None, home=None, dry_run=False):
    """Remove the copies of a session's files that its moves left in other slots.

    Of every file two copies stay: the one in the slot the session is pinned
    to, and the longest. Another one goes only when it is byte for byte the
    beginning of the longest, nothing wrote it for COPY_QUIET_SECONDS and
    nobody holds it open. A session with no history in its pinned slot is left.

    A move copies the history and changes the pin inside one Transaction. The
    comparison, which can read gigabytes, runs outside it; the decision and the
    removal run inside, and only for a session whose pin is still the one
    compared, with no move under way in the journal, and for files that are
    still the ones compared. A pool that is busy, or that cannot be written,
    ends the run (`stopped`); the next one goes on with the rest.
    """
    now = int(time.time()) if now is None else now
    home = str(Path.home()) if home is None else home
    with closing(database(pool)) as db:
        pins = db.execute("SELECT native,config FROM pins").fetchall()
    roots = {config_root(directory, home).resolve() for directory in
             [a["configurationDirectory"] for a in pool["accounts"]] + [config for _, config in pins]}
    done = {"dryRun": dry_run, "files": 0, "bytes": 0, "left": {}, "stopped": None}
    left = done["left"]

    def leave(why, files=1):
        left[why] = left.get(why, 0) + files

    for native, config in pins:
        pinned, surplus = (config_root(config, home) / "projects").resolve(), []
        found = session_copies(roots, native)
        if not any(name.name == f"{native}.jsonl" and path.is_relative_to(pinned)
                   for name, copies in found.items() for path in copies):
            if repeated := sum(len(copies) - 1 for copies in found.values()):
                leave("unpinned", repeated)
            continue
        for copies in found.values():
            if len(copies) < 2:
                continue
            try:
                seen = {path: path.stat() for path in copies}
                longest = max(copies, key=lambda path: (seen[path].st_size, path.is_relative_to(pinned),
                                                        seen[path].st_mtime))
                stay = [path for path in copies if path == longest or path.is_relative_to(pinned)]
                for path in copies:
                    if path in stay:
                        continue
                    if any(os.path.samestat(seen[path], seen[kept]) for kept in stay):
                        leave("same_file")  # one directory mounted in two slots
                    elif not owned_regular(path):
                        leave("mode")
                    elif now - seen[path].st_mtime < COPY_QUIET_SECONDS:
                        leave("recent")
                    elif digest(path) != digest(longest, seen[path].st_size):
                        leave("differs")
                    else:
                        surplus.append((path, seen[path], longest, seen[longest]))
            except OSError:
                leave("changed")
        if not surplus:
            continue
        try:
            with Transaction(pool) as db:
                pin = db.execute("SELECT config FROM pins WHERE native=?", (native,)).fetchone()
                step = db.execute("SELECT step FROM transfers WHERE native=? ORDER BY id DESC LIMIT 1",
                                  (native,)).fetchone()
                if pin != (config,) or step is not None and step[0] in ("decided", "writer_retired", "committed"):
                    leave("moving", len(surplus))
                    continue
                opened, files, freed = open_files(), done["files"], done["bytes"]
                for path, was, longest, kept in surplus:
                    try:
                        copy, whole = path.stat(), longest.stat()
                        if opened is None or str(path) in opened:
                            leave("open")
                        # The longest may have grown since; a transcript is only added to.
                        elif (not os.path.samestat(copy, was) or not os.path.samestat(whole, kept)
                                or (copy.st_size, copy.st_mtime_ns) != (was.st_size, was.st_mtime_ns)
                                or whole.st_size < kept.st_size):
                            leave("changed")
                        else:
                            if not dry_run:
                                path.unlink()
                            done["files"] += 1
                            done["bytes"] += was.st_size
                    except OSError:
                        leave("changed")
                if done["files"] > files and not dry_run:
                    journal(db, "copies_removed", now, key=native, files=done["files"] - files,
                            bytes=done["bytes"] - freed)
        except sqlite3.OperationalError as error:
            done["stopped"] = "busy" if "locked" in str(error) else str(error)
            break
    return done


def adopt_proxy(pool, *, body_config, workspace, native, now=None):
    """Copy one pinned session's local history into a seat-proxied body's own directory.

    Migration of a pool-host console to the seat proxy: the console then runs
    in `body_config` (no credential; the proxy picks the seat per request) and
    resumes the same native session there. The source slot keeps its copy and
    the pin is left as it is. A diverged copy in the body is refused. Prints
    slot names and a digest only.
    """
    if str(UUID(native)) != native:
        raise ValueError("Invalid Claude session identity")
    now = int(time.time()) if now is None else now
    target = Path(private_directory(body_config))
    if (target / ".credentials.json").exists():
        raise ValueError("A seat-proxied body directory holds no seat login")
    accounts = {a["email"]: a for a in named(pool)["accounts"]}
    if any(a.get("configurationDirectory") and Path(a["configurationDirectory"]) == target
           for a in accounts.values()):
        raise ValueError("A seat-proxied body directory is not a pool slot")
    with closing(database(pool)) as db:
        pin = db.execute("SELECT email,config FROM pins WHERE native=?", (native,)).fetchone()
    if pin is None or pin[1] is None:
        return {"native": native, "adopted": False, "reason": "no_pinned_history"}
    slot = accounts[pin[0]]["slot"] if pin[0] in accounts else "retired"
    try:
        copied = export_session(Path(private_directory(pin[1])), target, workspace, native)
    except (OSError, ValueError, HistoryConflict) as error:
        return {"native": native, "adopted": False, "slot": slot,
                "reason": "history_conflict" if isinstance(error, HistoryConflict) else "history_unreadable"}
    with Transaction(pool) as db:
        journal(db, "adopted_by_proxy", now, key=native, origin=slot, target="body", sha256=copied)
    return {"native": native, "adopted": True, "slot": slot, "sha256": copied}


def named(pool):
    """Give every account its slot name; unnamed slots are numbered by position."""
    for index, account in enumerate(pool["accounts"]):
        account.setdefault("slot", f"slot-{index + 1}")
    return pool


def account_result(account, binary, **extra):
    return {"email": account["email"], "configurationDirectory": account["configurationDirectory"],
            "binary": binary, "slot": account["slot"], **extra}


def previous_sdk_scope(db, native, pin, requested):
    if not requested:
        return {}
    matched = db.execute("""
        SELECT 1 FROM console_handoffs h
        WHERE h.native=? AND h.profile_scope='sdk/v1' AND h.previous_scope=?
          AND h.email=? AND h.config IS ? AND h.binary=?
          AND h.transition=(SELECT max(id) FROM transitions WHERE native=h.native)
    """, (native, requested, *pin)).fetchone()
    return {"previousScope": requested} if matched else {}


def reading_known(db, email, now):
    """Whether the slot has a provider reading recent enough to rely on."""
    latest = db.execute("SELECT max(observed) FROM usage WHERE email=?", (email,)).fetchone()[0]
    return latest is not None and latest >= now - FRESH_READING_SECONDS


def assess(db, pool, account, now, limits, authenticate, home, workspace):
    """One candidate's verdict for a quota decision (see VERDICTS)."""
    email = account["email"]
    if not eligible(account, now, fresh=True):
        return "expired"
    if email in limits or headroom(db, email, now) <= 0:
        return "limited"
    if account["configurationDirectory"] is None or not authenticate(pool["binary"], account, home, workspace):
        return "invalid_login"
    return "viable" if reading_known(db, email, now) else "unverified"


def interrupt_transfers_on(db, native, now):
    """A transfer row left before `committed` belongs to a writer that died.

    Its pin never moved (the pin and `committed` change in one transaction),
    so the origin copy is still the session's history. The row is closed as
    interrupted at the step it reached; a new decision starts the move again.
    """
    db.execute("""UPDATE transfers SET step='interrupted', detail=step, updated=?
                  WHERE native=? AND step IN ('decided','writer_retired')""", (now, native))


def decide_on(db, pool, native, now, *, home, workspace, authenticate, pinned_email, pinned_state):
    """The broker's versioned quota decision for one session, recorded durably.

    Candidates are tried in rank order until one is viable or all authorized
    slots are exhausted. A slot with an unknown or stale reading is not
    trusted as free: it is chosen only when no verified slot exists, and the
    decision says `verify` so a caller with a usage reader confirms it first.
    """
    accounts = {a["email"]: a for a in pool["accounts"]}
    interrupt_transfers_on(db, native, now)
    limits = dict(db.execute("SELECT email,resets FROM limits WHERE resets>?", (now,)))
    ordered, _ = ranked(db, pool, now, exclude={pinned_email}, fresh=True)
    ranked_emails = {a["email"] for a in ordered}
    # Slots with a recent reading first, each group in rank order; logins are
    # checked in that order until one candidate is usable.
    order = sorted(range(len(ordered)), key=lambda i: (not reading_known(db, ordered[i]["email"], now), i))
    candidates, target, verify = [], None, False
    for index in order:
        account = ordered[index]
        verdict = assess(db, pool, account, now, limits, authenticate, home, workspace)
        candidates.append({"slot": account["slot"], "verdict": verdict})
        if verdict in ("viable", "unverified"):
            target, verify = account, verdict == "unverified"
            break
    for account in pool["accounts"]:
        if account["email"] != pinned_email and account["email"] not in ranked_emails:
            verdict = "expired" if not eligible(account, now, fresh=True) else "limited"
            candidates.append({"slot": account["slot"], "verdict": verdict})
    origin = accounts.get(pinned_email)
    doc = {"schema": DECISION_SCHEMA, "native": native, "at": now,
           "pinned": origin["slot"] if origin else None, "pinnedState": pinned_state,
           "candidates": candidates}
    if not pool.get("failover"):
        doc["action"] = "failover_off"
    elif target is not None:
        doc.update(action="transfer", target=target["slot"], verify=verify)
    else:
        doc["action"] = "wait"
        resets = [resets for email, resets in limits.items() if email in accounts]
        if resets:
            doc["resetsAt"] = min(resets)
    previous = db.execute("SELECT max(revision) FROM decisions WHERE native=?", (native,)).fetchone()[0]
    doc["revision"] = (previous or 0) + 1
    db.execute("INSERT INTO decisions VALUES(?,?,?,?)", (native, doc["revision"], json.dumps(doc), now))
    db.execute("""DELETE FROM decisions WHERE native=? AND revision NOT IN
                  (SELECT revision FROM decisions WHERE native=? ORDER BY revision DESC LIMIT 16)""",
               (native, native))
    return doc


def pinned_state(account, limited, now):
    if account is None:
        return "unknown_slot"
    if account.get("expiresAt", float("inf")) <= now:
        return "expired"
    return "limited" if limited else "invalid_login"


def latest_decision(db, native):
    row = db.execute("SELECT doc FROM decisions WHERE native=? ORDER BY revision DESC LIMIT 1",
                     (native,)).fetchone()
    return json.loads(row[0]) if row else None


def decision(pool, *, native, home, workspace, original, now=None, authenticate=verified):
    """Decide (and record) where a session goes when its pinned slot cannot serve it.

    A usable pinned slot gives `continue` without recording anything.
    """
    if str(UUID(native)) != native:
        raise ValueError("Invalid Claude session identity")
    now = int(time.time()) if now is None else now
    accounts = {a["email"]: a for a in named(pool)["accounts"]}
    with Transaction(pool) as db:
        pin = db.execute("SELECT email,config,binary FROM pins WHERE native=?", (native,)).fetchone()
        if pin is None:
            pin = original["email"], original["configurationDirectory"], original["binary"]
        email, config, binary = pin
        account = accounts.get(email)
        limited = db.execute("SELECT 1 FROM limits WHERE email=? AND resets>?", (email, now)).fetchone()
        if (account is not None and not limited and account.get("expiresAt", float("inf")) > now
                and authenticate(binary, {"email": email, "configurationDirectory": config}, home, workspace)):
            return {"schema": DECISION_SCHEMA, "native": native, "at": now, "pinned": account["slot"],
                    "pinnedState": "usable", "action": "continue"}
        return decide_on(db, pool, native, now, home=home, workspace=workspace, authenticate=authenticate,
                         pinned_email=email, pinned_state=pinned_state(account, limited, now))


def begin_transfer(pool, *, native, decision, origin, target, now=None):
    """Record a move before its writer retires; returns the transfer row id.

    Only the latest recorded decision for this session may start a move, and
    only toward the slot it chose.
    """
    if str(UUID(native)) != native:
        raise ValueError("Invalid Claude session identity")
    now = int(time.time()) if now is None else now
    with Transaction(pool) as db:
        latest = latest_decision(db, native)
        if (latest is None or latest["revision"] != decision or latest.get("action") != "transfer"
                or latest.get("target") != target or latest.get("pinned") != origin):
            return None
        interrupt_transfers_on(db, native, now)
        return db.execute("""INSERT INTO transfers(native,decision,origin,target,step,started,updated)
                             VALUES(?,?,?,?,'decided',?,?)""",
                          (native, decision, origin, target, now, now)).lastrowid


def transfer_step(pool, transfer, step, detail=None, now=None):
    """Advance a transfer row; a closed row never reopens."""
    if step not in TRANSFER_STEPS + TRANSFER_ENDS:
        raise ValueError("Unknown transfer step")
    now = int(time.time()) if now is None else now
    with Transaction(pool) as db:
        return db.execute("""UPDATE transfers SET step=?, detail=coalesce(?,detail), updated=?
                             WHERE id=? AND step NOT IN ('committed','resumed','refused','interrupted')""",
                          (step, detail, now, transfer)).rowcount == 1


def transfer_history(pool, native=None, limit=20):
    """Recent transfers by slot name: the journal an operator or a test reads."""
    with closing(database(pool)) as db:
        rows = db.execute("""SELECT id,native,decision,origin,target,step,detail,transition,started,updated
                             FROM transfers WHERE ?1 IS NULL OR native=?1 ORDER BY id DESC LIMIT ?2""",
                          (native, limit)).fetchall()
    keys = ("id", "native", "decision", "origin", "target", "step", "detail", "transition", "started", "updated")
    return [dict(zip(keys, row)) for row in rows]



# Claude Code (2.1.346 and later) shows a dialog when a console resumes a
# session that another login started ("This session belongs to another
# account"). The pool never lets a console meet it: a resumed console session
# runs on the slot of its owner, the login of its transcript's latest
# `session-owner` record.
OWNER_DIALOG = "console_account_owner_dialog"
OWNER_UNAVAILABLE = "claude_owner_subscription_unavailable"
OWNER_RECORD = b'"session-owner"'
# The same owner journal entry for one session at most once per hour.
OWNER_JOURNAL_SECONDS = 3600


def latest_session_owner(path):
    """The login of a native transcript's latest `session-owner` record.

    None when the transcript is missing or, read to its end, holds no such
    record. {"unknown": why} when it cannot be read or that record is damaged:
    unknown is not absent. Otherwise {"accountUuid", "organizationUuid"}."""
    try:
        with open(path, "rb") as stream:
            if os.fstat(stream.fileno()).st_size == 0:
                return None
            with mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as text:
                end = len(text)
                while (found := text.rfind(OWNER_RECORD, 0, end)) >= 0:
                    start = text.rfind(b"\n", 0, found) + 1
                    stop = text.find(b"\n", found)
                    try:
                        record = json.loads(text[start:len(text) if stop < 0 else stop])
                    except ValueError:
                        return {"unknown": "damaged_owner_record"}
                    if isinstance(record, dict) and record.get("type") == "session-owner":
                        account = record.get("accountUuid")
                        if not isinstance(account, str) or not account:
                            return {"unknown": "damaged_owner_record"}
                        return {"accountUuid": account, "organizationUuid": record.get("organizationUuid")}
                    # The words inside another record (a message that quotes them).
                    end = start
    except FileNotFoundError:
        return None
    except (OSError, ValueError):
        return {"unknown": "transcript_unreadable"}
    return None


def slot_login(directory, home):
    """The login (accountUuid) a slot's profile names in `.claude.json`
    (never its credential file), or None when unreadable."""
    try:
        login = json.loads((config_root(directory, home) / ".claude.json").read_text())["oauthAccount"]["accountUuid"]
    except (OSError, ValueError, KeyError, TypeError):
        return None
    return login if isinstance(login, str) and login else None


def session_owner(pool, native, config, *, home, workspace):
    """Whose session NATIVE is, read from its transcript under CONFIG.

    None: no owner record (today's selection). {"state": "unknown", "why"}:
    the record or a slot's login could not be read; the pin is kept and
    nothing moves. {"state": "outside"}: the owner's login is in no slot.
    {"state": "owner", "account": pool account}: the session runs there."""
    try:
        owner = latest_session_owner(transcript_paths(config_root(config, home), workspace, native)[1])
    except (OSError, ValueError):
        owner = {"unknown": "transcript_unreadable"}
    if owner is None:
        return None
    if "unknown" in owner:
        return {"state": "unknown", "why": owner["unknown"]}
    unreadable = False
    for account in pool["accounts"]:
        login = slot_login(account["configurationDirectory"], home)
        if login == owner["accountUuid"]:
            return {"state": "owner", "account": account}
        unreadable = unreadable or login is None
    # A slot whose login cannot be read may be the owner's.
    return {"state": "unknown", "why": "slot_login_unreadable"} if unreadable else {"state": "outside"}


def journal_once(db, kind, now, *, key, **detail):
    """A journal entry, unless the same one for KEY is younger than an hour."""
    if db.execute("SELECT 1 FROM journal WHERE kind=? AND key=? AND at>?",
                  (kind, key, now - OWNER_JOURNAL_SECONDS)).fetchone() is None:
        journal(db, kind, now, key=key, **detail)


def owner_slot_name(pool, email):
    return next((a["slot"] for a in pool["accounts"] if a["email"] == email), "retired")


def owner_usable(db, pool, account, now, limits, *, home, workspace, authenticate):
    return (eligible(account, now, fresh=True) and account["email"] not in limits
            and headroom(db, account["email"], now) > 0
            and authenticate(pool["binary"], account, home, workspace))


def owner_waits(db, account, limits, now):
    """The ordinary quota wait of a session whose owner's slot cannot serve it.

    With a known reset it is `resetsAt`. A refusal without one is checked
    again at `recheckAt` (UNDATED_REJECTION_SECONDS after it was observed),
    so the wait is never without an end."""
    result = {"reason": OWNER_UNAVAILABLE, "slot": account["slot"]}
    if account["email"] in limits:
        result["resetsAt"] = limits[account["email"]]
    else:
        undated = db.execute("""SELECT max(observed) FROM usage WHERE email=? AND status='rejected'
                                AND resets IS NULL""", (account["email"],)).fetchone()[0]
        if undated is not None and undated + UNDATED_REJECTION_SECONDS > now:
            result["recheckAt"] = undated + UNDATED_REJECTION_SECONDS
    return result


OWNER_MOVE_UNAVAILABLE = "claude_owner_move_unavailable"
STOP_UNCONFIRMED = "console_stop_unconfirmed"


def move_gate(db, pool, native, pin, account, now, *, home, workspace, authenticate, console, writer_gone=True):
    """The one check before any move changes a session's pin, or None.

    Every kind of move (quota, expired, auth, headroom, separate, owner)
    passes it at commit, in `hand_off`:
    - the target is usable: not expired or draining, not limited, with
      headroom, its login valid;
    - the history is proven: the session's transcript on its pinned slot is
      present (missing is not proven);
    - for a console session, the owner: the latest `session-owner` of the
      transcript it runs on is the target slot's login (or absent), with the
      same `session_owner` the selection uses;
    - for a console session, its writer: the caller observed the console's
      process end (`writer_gone`) before anything is exported."""
    email = account["email"]
    limited = db.execute("SELECT resets FROM limits WHERE email=? AND resets>?", (email, now)).fetchone()
    if (not eligible(account, now, fresh=True) or limited or headroom(db, email, now) <= 0
            or not authenticate(pool["binary"], account, home, workspace)):
        return {"reason": "claude_pinned_subscription_unavailable", **({"resetsAt": limited[0]} if limited else {})}
    try:
        _, source, _ = transcript_paths(config_root(pin[1], home), workspace, native)
        if source.resolve(strict=True) != source or not owned_regular(source):
            return {"reason": "claude_continuation_history_unverified"}
    except (OSError, ValueError):
        return {"reason": "claude_continuation_history_unverified"}
    if console:
        owner = session_owner(pool, native, pin[1], home=home, workspace=workspace)
        if owner is not None and (owner["state"] != "owner" or owner["account"]["email"] != email):
            # On that slot Claude Code would show the account-owner dialog.
            return {"reason": OWNER_DIALOG, "owner": owner["state"]}
        if writer_gone is not True:
            return {"reason": STOP_UNCONFIRMED}
    return None


def leftover_configuration(db, pool, now):
    """Journal, once, pool file keys that are no longer read (retired
    `continuations`). The file stays valid; nothing chooses by them."""
    for key in pool.get("leftoverConfiguration", ()):
        if db.execute("SELECT 1 FROM journal WHERE kind='pool_configuration_leftover' AND key=?",
                      (key,)).fetchone() is None:
            journal(db, "pool_configuration_leftover", now, key=key, why="retired_and_ignored")


def select_account(pool, *, home, workspace, native, resumed, original, scope=None, now=None,
                   authenticate=verified, allowHandoff=True, allowProactive=True, sdk=False, activeAgents=0,
                   separate=False, humanOriginal=None):
    """Select or keep the session's slot.

    `separate` (arbiter sessions): never share a slot with another session active
    in the last five hours when a free slot exists. A fresh session takes the
    least used free slot; a resumed SDK session whose slot gained another active
    session is offered a move (`separate`), which needs no console restart.

    `humanOriginal` (Gateway's turn marker) arms the pool breaker: True clears
    the session's counters and any hold; False counts an automatic turn, refuses
    a held session, holds one over its spend bound and holds, instead of
    moving, a runaway session whose slot cannot serve it. None (a caller that
    does not know) leaves the breaker out of this selection.
    """
    if str(UUID(native)) != native:
        raise ValueError("Invalid Claude session identity")
    now = int(time.time()) if now is None else now
    accounts = {a["email"]: a for a in named(pool)["accounts"]}
    with Transaction(pool) as db:
        pin = db.execute("SELECT email,config,binary FROM pins WHERE native=?", (native,)).fetchone()
        if pin is None and resumed:
            # The legacy session already chose this identity before pooling.
            pin = original["email"], original["configurationDirectory"], original["binary"]
        automatic = None
        if humanOriginal is True:
            reset_on(db, native, now, "human")
        elif humanOriginal is False:
            settings = breaker_settings(pool)
            breaker_row(db, native, now)
            db.execute("UPDATE breaker SET turns=turns+1, updated=? WHERE key=?", (now, native))
            row = breaker_row(db, native, now)
            if row["held_at"] is not None:
                return held_refusal(row)
            if pin is not None and resumed:
                # Work since the last human prompt, also inside one native turn
                # (tool loops, Stop-hook and /goal continuations).
                seen = transcript_activity(transcript_paths(config_root(pin[1], home), workspace, native)[1],
                                           since=row["reset_at"])
                db.execute("""UPDATE breaker SET streak=max(streak,?), requests=max(requests,?),
                              tokens=max(tokens,?) WHERE key=?""",
                           (seen["continuations"], seen["requests"], seen["tokens"], native))
                # Volume only alerts; it never refuses a turn.
                spend_alerts_on(db, native, settings, now)
                automatic = runaway(breaker_row(db, native, now), settings, loop_state(db, native))
        limits = dict(db.execute("SELECT email,resets FROM limits WHERE resets>?", (now,)))
        leftover_configuration(db, pool, now)
        # A resumed console session runs on its owner's slot (see OWNER_DIALOG);
        # every rule below that could choose another slot defers to it.
        owner = session_owner(pool, native, pin[1], home=home, workspace=workspace) \
            if resumed and not sdk and pin is not None else None
        owned = owner["account"] if owner is not None and owner["state"] == "owner" else None
        if owner is not None and owner["state"] == "outside":
            journal_once(db, "owner_outside_pool", now, key=native, origin=owner_slot_name(pool, pin[0]))
            return {"reason": OWNER_DIALOG, "owner": "outside_pool"}
        if owner is not None and owner["state"] == "unknown":
            journal_once(db, "owner_unknown", now, key=native, origin=owner_slot_name(pool, pin[0]),
                         why=owner["why"], kept="pin")
        if pin is not None:
            email, config, binary = pin
            account = accounts.get(email)
            effective = {"email": email, "configurationDirectory": config}
            scope_receipt = previous_sdk_scope(db, native, pin, scope) if sdk else {}
            if owned is not None and owned["email"] != email:
                # Not on its owner's slot: move there by the verified export,
                # or wait for that slot; never meet the dialog elsewhere.
                db.execute("INSERT OR IGNORE INTO pins VALUES(?,?,?,?)", (native, *pin))
                if not owner_usable(db, pool, owned, now, limits, home=home, workspace=workspace,
                                    authenticate=authenticate):
                    journal_once(db, "owner_wait", now, key=native, origin=account["slot"] if account else "retired",
                                 target=owned["slot"])
                    return owner_waits(db, owned, limits, now)
                if not (pool.get("failover") and allowHandoff):
                    # The move is not allowed now: hold, never run on a slot
                    # that is not the owner's.
                    why = "failover_off" if not pool.get("failover") else "move_not_allowed_now"
                    journal_once(db, "owner_move_held", now, key=native,
                                 origin=account["slot"] if account else "retired", target=owned["slot"], why=why)
                    return {"reason": OWNER_MOVE_UNAVAILABLE, "slot": owned["slot"], "why": why}
                journal_once(db, "owner_move_offer", now, key=native,
                             origin=account["slot"] if account else "retired", target=owned["slot"])
                return {"reason": "claude_pool_owner_handoff", "handoff": {
                    "from": {"email": email, "configurationDirectory": config, "binary": binary,
                             "slot": account["slot"] if account else None},
                    "to": account_result(owned, pool["binary"]), "reason": "owner"}}
            if account and account.get("expiresAt", float("inf")) > now and email not in limits \
                    and authenticate(binary, effective, home, workspace):
                # Persist legacy identity too. A later profile edit cannot move it.
                db.execute("INSERT OR IGNORE INTO pins VALUES(?,?,?,?)", (native, *pin))
                # The session now starts on the slot a committed transfer chose.
                db.execute("""UPDATE transfers SET step='resumed', updated=? WHERE native=? AND step='committed'
                              AND target=?""", (now, native, account["slot"]))
                current = {**effective, "binary": binary, "slot": account["slot"], **scope_receipt}
                room = round(100 * headroom(db, email, now))
                # An early (headroom) move restarts the console, so it is off unless the
                # owner enables it, and never happens while subagents of the session work.
                if (pool.get("failover") and pool.get("proactiveMoves", False) and allowHandoff
                        and allowProactive and resumed and not activeAgents and not automatic and owner is None
                        and room <= proactive_threshold(db, email, now, activeAgents)
                        and not recently_moved_early(db, native, now)):
                    for target in ranked(db, pool, now, exclude={email})[0]:
                        if round(100 * headroom(db, target["email"], now)) - room >= 15 and authenticate(
                                pool["binary"], target, home, workspace):
                            return {"reason": "claude_pool_headroom_handoff", "handoff": {
                                "from": current, "to": account_result(target, pool["binary"]),
                                "reason": "headroom"}}
                if (separate and sdk and pool.get("failover") and allowHandoff and resumed and not automatic
                        and others(db, email, native, now)
                        and not recently_moved(db, native, now, "separate")):
                    for target in ranked(db, pool, now, exclude={email})[0]:
                        if not others(db, target["email"], native, now) and authenticate(
                                pool["binary"], target, home, workspace):
                            return {"reason": "claude_pool_separate_handoff", "handoff": {
                                "from": current, "to": account_result(target, pool["binary"]),
                                "reason": "separate"}}
                touch(db, native, email, now)
                return current
            if owned is not None:
                # Its owner's slot is the pinned one and cannot serve it: an
                # ordinary quota wait, never a move to another slot.
                journal_once(db, "owner_wait", now, key=native, origin=owned["slot"], target=owned["slot"])
                return owner_waits(db, owned, limits, now)
            result = {"reason": "claude_pinned_subscription_unavailable"}
            if email in limits:
                result["resetsAt"] = limits[email]
            if owner is not None:
                # Owner unknown: the pin is kept and nothing moves.
                return result
            if pool.get("failover") and allowHandoff and resumed and automatic:
                # Pool breaker: a stuck session is never moved to another seat. It waits
                # for its own seat (or a human message, a progress verdict, the owner's release).
                refused = refuse_move(db, native, automatic, now, breaker_settings(pool), limits.get(email))
                return {**result, "failoverRefused": refused["refused"]}
            if pool.get("failover") and allowHandoff and resumed:
                # A legacy binding becomes an explicit pin so its handoff can commit.
                db.execute("INSERT OR IGNORE INTO pins VALUES(?,?,?,?)", (native, *pin))
                # Offer, without committing, the slot the broker's decision
                # chose. The worker first proves the retained scope against
                # the pinned identity, then records the transfer before it
                # retires the writer.
                decided = decide_on(db, pool, native, now, home=home, workspace=workspace,
                                    authenticate=authenticate, pinned_email=email,
                                    pinned_state=pinned_state(account, email in limits, now))
                result["decision"] = decided
                if decided["action"] == "transfer":
                    target = next(a for a in accounts.values() if a["slot"] == decided["target"])
                    result["handoff"] = {
                        "from": {"email": email, "configurationDirectory": config, "binary": binary,
                                 "slot": account["slot"] if account else None, **scope_receipt},
                        "to": account_result(target, pool["binary"]),
                        "decision": decided["revision"],
                    }
                elif "resetsAt" in decided and "resetsAt" not in result:
                    result["resetsAt"] = decided["resetsAt"]
            return result

        floor_watch(db, pool, now)
        candidates, resets = ranked(db, pool, now)
        if separate:
            # Free slots first, then the least used; ranking order breaks ties.
            candidates = sorted(candidates, key=lambda a: others(db, a["email"], native, now))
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


def select_call(pool, *, now=None, exclude=()):
    """Choose a slot for one session-free call: the best ranked slot, no pin.

    Used by pool-call for bounded model requests that never resume. The cursor
    advances like a new session so calls spread across slots. Slots in
    `exclude` (by slot name) were already tried for this call.
    """
    now = int(time.time()) if now is None else now
    named(pool)
    skip = {a["email"] for a in pool["accounts"] if a["slot"] in set(exclude)}
    with Transaction(pool) as db:
        candidates, resets = ranked(db, pool, now, exclude=skip)
        for account in candidates:
            if account["configurationDirectory"] is None:
                continue
            db.execute("INSERT INTO cursor VALUES(1,?) ON CONFLICT(singleton) DO UPDATE SET email=excluded.email",
                       (account["email"],))
            return account_result(account, pool["binary"])
    result = {"reason": "claude_subscription_pool_unavailable"}
    if resets:
        result["resetsAt"] = min(resets)
    return result


LEASE_KEY = re.compile(r"[a-z0-9][a-z0-9-]{0,31}:[A-Za-z0-9_-]{1,64}")

def breaker_settings(pool):
    return {**BREAKER_DEFAULTS, **pool.get("breaker", {})}


def weighted_tokens(usage):
    """Spend of one answered request: cache reads count one tenth, the rest in full."""
    if not isinstance(usage, dict):
        return 0

    def count(name):
        value = usage.get(name)
        return value if type(value) is int and value > 0 else 0
    return (count("input_tokens") + count("cache_creation_input_tokens") + count("output_tokens")
            + count("cache_read_input_tokens") // 10)


REMINDER = re.compile(r"<system-reminder>.*?</system-reminder>", re.S)


def classify_text(text):
    """Who started a turn with this text: 'continuation', 'automatic', 'command' or 'human'.

    A heuristic over what Claude Code sends: system reminders are ignored;
    Stop-hook feedback and Gateway goal rounds are continuations; a finished
    background task or an empty prompt is automatic; any other typed text is
    taken as human (it was typed or pasted into the session).
    """
    text = REMINDER.sub("", text if isinstance(text, str) else "").lstrip()
    if not text:
        return "automatic"
    if text.startswith(CONTINUATION_PREFIXES):
        return "continuation"
    if text.startswith(AUTOMATIC_PREFIXES):
        return "automatic"
    if text.startswith(COMMAND_PREFIXES):
        return "command"
    return "human"


def message_kind(message):
    """Classify the last message of a model request: a tool result continues the running turn ('tool')."""
    content = message.get("content") if isinstance(message, dict) else None
    if isinstance(content, str):
        return classify_text(content)
    if not isinstance(content, list):
        return "unknown"
    if any(isinstance(block, dict) and block.get("type") == "tool_result" for block in content):
        return "tool"
    return classify_text("".join(block["text"] for block in content if isinstance(block, dict)
                                 and block.get("type") == "text" and isinstance(block.get("text"), str)))


def transcript_activity(path, limit=4 * 1024 * 1024, since=None):
    """Main-thread work since the last human prompt in a native transcript tail.

    {continuations, requests, tokens}; zeros when the transcript is unreadable.
    With `since` (a breaker reset: human message or owner release), rows at or
    before it, or without a readable time, are not counted.
    Content is classified in memory and never returned.
    """
    result = {"continuations": 0, "requests": 0, "tokens": 0}
    try:
        with open(path, "rb") as stream:
            stream.seek(0, os.SEEK_END)
            stream.seek(max(0, stream.tell() - limit))
            raw = stream.read()
    except (OSError, TypeError):
        return result
    seen = set()
    for line in raw.splitlines():
        try:
            row = json.loads(line)
        except ValueError:
            continue
        if not isinstance(row, dict) or row.get("isSidechain"):
            continue
        if since is not None:
            try:
                at = calendar.timegm(time.strptime(row["timestamp"][:19], "%Y-%m-%dT%H:%M:%S"))
            except (KeyError, TypeError, ValueError):
                continue
            if at <= since:
                continue
        message = row.get("message") if isinstance(row.get("message"), dict) else {}
        if row.get("type") == "user":
            kind = message_kind(message)
            if kind == "human" and not row.get("isMeta"):
                result, seen = {"continuations": 0, "requests": 0, "tokens": 0}, set()
            elif kind == "continuation":
                result["continuations"] += 1
        elif row.get("type") == "assistant" and isinstance(message.get("usage"), dict):
            ident = message.get("id") or row.get("requestId") or row.get("uuid")
            if ident in seen:
                continue
            seen.add(ident)
            result["requests"] += 1
            result["tokens"] += weighted_tokens(message["usage"])
    return result


BREAKER_FIELDS = ("streak", "turns", "requests", "tokens", "fingerprint", "human_at", "held_at", "held_reason",
                  "slot", "context", "reset_at")
# Alert tiers: severity and whether the tier resolves by itself.
ALERT_TIERS = {"spend": "warning", "volume": "error", "failover": "error", "hold": "error", "reserve": "error",
               "blocked": "error", "login": "warning"}


def breaker_row(db, key, now):
    db.execute("INSERT OR IGNORE INTO breaker(key, updated) VALUES(?,?)", (key, now))
    return dict(zip(BREAKER_FIELDS, db.execute(f"SELECT {','.join(BREAKER_FIELDS)} FROM breaker WHERE key=?",
                                               (key,)).fetchone()))


def runaway(row, settings, loop=None):
    """Why a session must keep its seat; None when it may change seats.

    Loop-aware (the default): only a session the loop guard judged stuck or
    repeating since its last human message (`loop` == "stuck") keeps its seat.
    A valid loop (an active goal that progresses, tool results that do not
    repeat) and automatic work nobody judged stuck change seats like any
    session; the velocity hold stays the backstop for loops nobody judged.
    With "loopAware": false the automatic counters decide, as before.
    """
    if settings.get("loopAware", True):
        return "loop_stuck" if loop == "stuck" else None
    if row["streak"] >= settings["continuations"]:
        return "continuations"
    if row["turns"] >= settings["turns"]:
        return "turns"
    return None


def over_volume(row, settings):
    """Volume since the last human message that raises an alert; volume never stops a session."""
    if row["requests"] >= settings["requests"]:
        return "requests"
    if row["tokens"] >= settings["tokens"]:
        return "tokens"
    return None


def held_refusal(row):
    return {"reason": BREAKER_HELD, "held": row["held_reason"], "heldAt": row["held_at"]}


def session_detail(db, key, row, settings, now):
    """Metadata an alert carries about its session; never conversation content."""
    detail = json.loads(row["context"]) if row.get("context") else {}
    if row.get("slot"):
        detail["slot"] = row["slot"]
    requests, tokens = window_spend(db, key, row, settings, now)
    detail.update(requests=row["requests"], tokens=row["tokens"], streak=row["streak"], turns=row["turns"],
                  windowRequests=requests, windowTokens=tokens, windowSeconds=settings["alertWindow"],
                  perMinute=db.execute("SELECT COALESCE(SUM(requests),0) FROM breaker_requests WHERE key=? AND at>?",
                                       (key, now - 60)).fetchone()[0])
    if row["human_at"] is not None:
        detail["minutesSinceHuman"] = (now - row["human_at"]) // 60
    return detail


def open_alert(db, key, tier, reason, now, settings, extra=None):
    """One open alert per session and tier; a repeat while it is open is dropped."""
    if db.execute("SELECT 1 FROM breaker_open WHERE key=? AND tier=?", (key, tier)).fetchone():
        return False
    detail = {**session_detail(db, key, breaker_row(db, key, now), settings, now), **(extra or {})}
    db.execute("INSERT INTO breaker_open VALUES(?,?,?)", (key, tier, now))
    db.execute("INSERT INTO breaker_alerts(key,tier,hold,state,reason,detail,at) VALUES(?,?,?,'open',?,?,?)",
               (key, tier, now, reason, json.dumps(detail, sort_keys=True), now))
    return True


def resolve_alert(db, key, tier, by, now):
    opened = db.execute("SELECT opened FROM breaker_open WHERE key=? AND tier=?", (key, tier)).fetchone()
    if opened is None:
        return False
    db.execute("DELETE FROM breaker_open WHERE key=? AND tier=?", (key, tier))
    db.execute("INSERT INTO breaker_alerts(key,tier,hold,state,reason,detail,at) VALUES(?,?,?,'resolved',?,'{}',?)",
               (key, tier, opened[0], by, now))
    return True


def hold_on(db, key, reason, now, settings):
    """Hold a session (velocity only) and open its alert; an existing hold is kept."""
    row = breaker_row(db, key, now)
    if row["held_at"] is not None:
        return row
    db.execute("UPDATE breaker SET held_at=?, held_reason=?, updated=? WHERE key=?", (now, reason, now, key))
    open_alert(db, key, "hold", reason, now, settings)
    return {**row, "held_at": now, "held_reason": reason}


def refuse_move(db, key, reason, now, settings, resets=None):
    """A runaway session's seat move is refused and alerted; its current seat keeps serving it."""
    open_alert(db, key, "failover", "failover_" + reason, now, settings)
    refusal = {"reason": FAILOVER_REFUSED, "refused": reason}
    if resets:
        refusal["resetsAt"] = resets
    return refusal


def human_recent(row, settings, now):
    """Whether the last human message is within the first tier's grace."""
    return row["human_at"] is not None and now - row["human_at"] < settings["humanGrace"]


def window_spend(db, key, row, settings, now):
    """(requests, weighted tokens) in the alert window, counted from the end of the human grace only."""
    since = now - settings["alertWindow"]
    if row["human_at"] is not None:
        since = max(since, row["human_at"] + settings["humanGrace"])
    found = db.execute("SELECT COALESCE(SUM(requests),0), COALESCE(SUM(tokens),0) FROM breaker_requests "
                       "WHERE key=? AND at>?", (key, since)).fetchone()
    return found[0], found[1]


def spend_alerts_on(db, key, settings, now):
    """The alert tiers: high spend in the window (resolves when it falls back) and volume since the human."""
    row = breaker_row(db, key, now)
    requests, tokens = window_spend(db, key, row, settings, now)
    if human_recent(row, settings, now):
        resolve_alert(db, key, "spend", "human_recent", now)
    elif requests >= settings["alertRequests"] or tokens >= settings["alertTokens"]:
        open_alert(db, key, "spend", "spend", now, settings)
    elif requests * 2 < settings["alertRequests"] and tokens * 2 < settings["alertTokens"]:
        resolve_alert(db, key, "spend", "fell_back", now)
    reason = over_volume(row, settings)
    if reason:
        open_alert(db, key, "volume", reason, now, settings)


def breaker_sweep(pool, now=None):
    """Resolve high-spend alerts whose window fell back or whose human message is recent."""
    now = int(time.time()) if now is None else now
    settings = breaker_settings(pool)
    with Transaction(pool) as db:
        for (key,) in db.execute("SELECT key FROM breaker_open WHERE tier='spend'").fetchall():
            row = breaker_row(db, key, now)
            requests, tokens = window_spend(db, key, row, settings, now)
            if human_recent(row, settings, now):
                resolve_alert(db, key, "spend", "human_recent", now)
            elif requests * 2 < settings["alertRequests"] and tokens * 2 < settings["alertTokens"]:
                resolve_alert(db, key, "spend", "fell_back", now)
        db.execute("DELETE FROM breaker_requests WHERE at<=?", (now - max(60, settings["alertWindow"]),))
        db.execute("DELETE FROM breaker_origins WHERE at<=?", (now - 2 * 86400,))
        # Idle sessions are forgotten after 30 days; a hold or open alert stays until resolved.
        db.execute("""DELETE FROM breaker WHERE updated<? AND held_at IS NULL
                      AND key NOT IN (SELECT key FROM breaker_open)""", (now - 30 * 86400,))
        db.execute("DELETE FROM breaker_loops WHERE at<?", (now - 30 * 86400,))


def reset_on(db, key, now, by, fingerprint=None):
    """Clear a session's counters; a hold is released and every open alert resolved.

    Returns whether the session was held or had a refused seat move.
    """
    row = breaker_row(db, key, now)
    stopped = row["held_at"] is not None or db.execute(
        "SELECT 1 FROM breaker_open WHERE key=? AND tier='failover'", (key,)).fetchone() is not None
    for tier in ALERT_TIERS:
        resolve_alert(db, key, tier, by, now)
    db.execute("""UPDATE breaker SET streak=0, turns=0, requests=0, tokens=0, held_at=NULL, held_reason=NULL,
                  human_at=CASE WHEN ?='human' THEN ? ELSE human_at END, reset_at=?,
                  fingerprint=coalesce(?, fingerprint), updated=? WHERE key=?""",
               (by, now, now, fingerprint, now, key))
    db.execute("DELETE FROM breaker_requests WHERE key=?", (key,))
    # A human message or the owner's release ends the loop guard's judgment too.
    db.execute("DELETE FROM breaker_loops WHERE key=?", (key,))
    return stopped


def breaker_key(key):
    if isinstance(key, str) and (LEASE_KEY.fullmatch(key) or (len(key) == 36 and str(UUID(key)) == key)):
        return key
    raise ValueError("Invalid breaker session key")


def turn_digest(text):
    """The hash a body declares for a typed turn and the proxy compares; never the text."""
    return hashlib.sha256(REMINDER.sub("", text if isinstance(text, str) else "").strip().encode()).hexdigest()


def loop_state(db, key):
    """The loop guard's latest verdict on a session since its last reset ('stuck' or 'valid'), or None."""
    found = db.execute("SELECT verdict FROM breaker_loops WHERE key=?", (key,)).fetchone()
    return found[0] if found else None


def loop_verdict(pool, *, key, verdict, decision=None, now=None):
    """Record the loop guard's verdict on a session; the latest one counts.

    'stuck' (a paused or stopped loop: repeated replies, the same failure over
    and over, a decider's loop verdict, the velocity breaker) keeps the session
    on its seat (`runaway`); 'valid' (the decider saw progress) lets it change
    seats again. A human message or the owner's release clears it. `decision`
    is the loop guard's label (no conversation content). Returns the verdict.
    """
    breaker_key(key)
    if verdict not in LOOP_VERDICTS or not (decision is None or (
            isinstance(decision, str) and re.fullmatch(r"[a-z_]{1,32}", decision))):
        raise ValueError("Invalid loop verdict")
    now = int(time.time()) if now is None else now
    with Transaction(pool) as db:
        db.execute("""INSERT INTO breaker_loops VALUES(?,?,?,?) ON CONFLICT(key) DO UPDATE SET
                      verdict=excluded.verdict, decision=excluded.decision, at=excluded.at""",
                   (key, verdict, decision, now))
    return verdict


def declare_origin(pool, *, key, digest, origin, now=None):
    """A body's declaration of who started a typed turn (Gateway's humanOriginal marker), by text hash."""
    breaker_key(key)
    if origin not in ("human", "automatic") or not isinstance(digest, str) or not re.fullmatch(r"[0-9a-f]{64}", digest):
        raise ValueError("Invalid turn origin")
    now = int(time.time()) if now is None else now
    with Transaction(pool) as db:
        db.execute("""INSERT INTO breaker_origins VALUES(?,?,?,?) ON CONFLICT(key, digest)
                      DO UPDATE SET origin=excluded.origin, at=excluded.at""", (key, digest, origin, now))


def declared_origin(pool, *, key, digest=None, digests=()):
    """The declared origin of a typed turn: 'human' when any candidate digest was declared human."""
    candidates = [d for d in (digest, *digests) if isinstance(d, str)]
    if not candidates:
        return None
    with closing(database(pool)) as db:
        found = {row[0] for row in db.execute(
            "SELECT origin FROM breaker_origins WHERE key=? AND digest IN (%s)" % ",".join("?" * len(candidates)),
            (key, *candidates))}
    return "human" if "human" in found else ("automatic" if "automatic" in found else None)


def breaker_observe(pool, *, key, kind, fingerprint=None, context=None, now=None):
    """Count one model request of a proxied session; hold it only on sustained velocity.

    kind: 'human' (a fresh human prompt: clears the counters, a hold and the
    alerts), 'continuation', 'automatic' (a turn started without a human),
    'tool', 'unknown' (the running turn continues) or 'auxiliary' (not
    counted). A turn-starting kind counts once per distinct fingerprint, so a
    retried request is not a new turn. Volume raises alerts and never stops a
    session. `context` is alert metadata (counts and flags, never content).
    Returns {held: False[, runaway]} or the velocity refusal.
    """
    breaker_key(key)
    now = int(time.time()) if now is None else now
    settings = breaker_settings(pool)
    with Transaction(pool) as db:
        row = breaker_row(db, key, now)
        fresh = fingerprint is not None and fingerprint != row["fingerprint"]
        if kind == "human" and fresh:
            reset_on(db, key, now, "human", fingerprint)
        elif kind in ("continuation", "automatic") and fresh:
            db.execute("UPDATE breaker SET streak=streak+?, turns=turns+1, fingerprint=? WHERE key=?",
                       (1 if kind == "continuation" else 0, fingerprint, key))
        if isinstance(context, dict):
            db.execute("UPDATE breaker SET context=? WHERE key=?", (json.dumps(context, sort_keys=True), key))
        if kind != "auxiliary":
            db.execute("UPDATE breaker SET requests=requests+1, updated=? WHERE key=?", (now, key))
            db.execute("INSERT INTO breaker_requests VALUES(?,?,1,0)", (key, now))
            db.execute("DELETE FROM breaker_requests WHERE at<=?", (now - max(60, settings["alertWindow"]),))
            spend_alerts_on(db, key, settings, now)
        row = breaker_row(db, key, now)
        if row["held_at"] is None and kind != "auxiliary":
            rate = db.execute("SELECT COALESCE(SUM(requests),0) FROM breaker_requests WHERE key=? AND at>?",
                              (key, now - 60)).fetchone()[0]
            if rate > settings["perMinute"]:
                row = hold_on(db, key, "velocity", now, settings)
        if row["held_at"] is not None:
            return held_refusal(row)
        reason = runaway(row, settings, loop_state(db, key))
        return {"held": False, **({"runaway": reason} if reason else {})}


def breaker_spend(pool, *, key, tokens, slot=None, now=None):
    """Add an answered request's weighted tokens; spend raises alerts, never a hold."""
    breaker_key(key)
    now = int(time.time()) if now is None else now
    if type(tokens) is not int or tokens < 0:
        return False
    settings = breaker_settings(pool)
    with Transaction(pool) as db:
        breaker_row(db, key, now)
        db.execute("UPDATE breaker SET tokens=tokens+?, slot=coalesce(?, slot), updated=? WHERE key=?",
                   (tokens, slot, now, key))
        if tokens:
            db.execute("INSERT INTO breaker_requests VALUES(?,?,0,?)", (key, now, tokens))
        spend_alerts_on(db, key, settings, now)
        return True


def release(pool, key, now=None):
    """Owner release: a velocity hold or a refused seat move ends and the counters restart."""
    breaker_key(key)
    now = int(time.time()) if now is None else now
    with Transaction(pool) as db:
        return {"key": key, "released": reset_on(db, key, now, "owner")}


# Alerts' answers that refuse a record itself (dashboard/alerts.py codes, daimon-alerts receiver):
# retrying the same record can never be accepted.
REJECTED_ALERTS = {"invalid_request", "payload_too_large", "unsupported_media_type", "stale_revision",
                   "revision_conflict", "provenance_conflict", "resolved_incident", "projection_too_large"}


def breaker_drain(pool, *, publish=None, now=None):
    """Forward new breaker alerts to daimon-alerts through the existing incident client.

    `breakerAlerts` in the pool file names the private producer configuration
    of scripts/goal_recovery_alerts.py (Alerts client settings plus
    producer_id, receiving_scope and resource_ref). Records go oldest first;
    the cursor advances only past an accepted incident, and incident ids and
    revisions are deterministic, so a replay after a lost reply is idempotent.
    Resolutions are ordinary resolved revisions, which the receiver never
    announces. Returns counts only.
    """
    path = pool.get("breakerAlerts")
    if not path:
        return {"state": "not_configured"}
    config = json.loads(private_file(path, limit=65536))
    if publish is None:
        sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
        from scripts.goal_recovery_alerts import publish
    with closing(database(pool)) as db:
        row = db.execute("SELECT delivered FROM breaker_cursor WHERE singleton=1").fetchone()
    cursor, delivered = (row[0] if row else 0), 0
    records = breaker_alerts(pool, after=cursor, producer_id=config["producer_id"],
                             receiving_scope=config["receiving_scope"], resource_ref=config["resource_ref"])
    rejected = 0
    for record in records:
        try:
            publish(config, record["incident"])
        except Exception as error:  # noqa: BLE001 - no client text enters logs
            code = error.args[0] if error.args and isinstance(error.args[0], str) else None
            if code not in REJECTED_ALERTS:
                # Alerts unreachable or unauthorized: the next run retries this record.
                return {"state": "unavailable", "delivered": delivered, "rejected": rejected,
                        "pending": len(records) - delivered - rejected}
            # Alerts refused this record itself: retrying cannot succeed, so it must not hold the
            # records after it. It is journaled (id, tier, code) and the cursor passes it.
            with Transaction(pool) as db:
                journal(db, "alert_rejected", int(time.time()), key=record["key"], record=record["id"],
                        tier=record["tier"], code=code)
            rejected += 1
        else:
            delivered += 1
        with Transaction(pool) as db:
            db.execute("""INSERT INTO breaker_cursor VALUES(1,?) ON CONFLICT(singleton)
                          DO UPDATE SET delivered=max(delivered, excluded.delivered)""", (record["id"],))
    return {"state": "delivered", "delivered": delivered, "rejected": rejected, "pending": 0}


def journal_entries(db, *, after=0, limit=None):
    """Pool journal entries after id `after`, newest last (with `limit`, the latest ones)."""
    query = "SELECT id,at,kind,key,origin,target,detail FROM journal WHERE id>? ORDER BY id DESC"
    rows = db.execute(query + (" LIMIT ?" if limit else ""), (int(after), limit) if limit else (int(after),))
    return [{"schema": JOURNAL_SCHEMA, "id": ident, "at": at, "kind": kind, "key": key, "origin": origin,
             "target": target, **json.loads(detail)} for ident, at, kind, key, origin, target, detail in
            reversed(rows.fetchall())]


def held_sessions(db):
    return [{"key": key, "reason": reason, "heldAt": at, "streak": streak, "turns": turns,
             "requests": requests, "tokens": tokens}
            for key, reason, at, streak, turns, requests, tokens in db.execute(
                """SELECT key, held_reason, held_at, streak, turns, requests, tokens FROM breaker
                   WHERE held_at IS NOT NULL ORDER BY held_at""")]


def alert_operation(key):
    """The session key in a daimon-alerts identifier: `claude-pool_<body>_<session>`.

    A body name has no underscore; a broker session (native UUID) has no body.
    """
    body, _, session = key.rpartition(":")
    return "claude-pool_" + body + "_" + session


def operation_key(operation):
    """The session key back from an alert's operation_id; None for anything else."""
    if not isinstance(operation, str) or not operation.startswith("claude-pool_"):
        return None
    body, _, session = operation[len("claude-pool_"):].partition("_")
    return (body + ":" + session) if body else session


ALERT_TEXT = {
    "hold": ("Claude pool breaker held session {key} on sustained request velocity ({counts}).",
             "Inspect the session's loop. A human message in it, or the owner's account-pool.py release, "
             "resumes it."),
    "failover": ("Claude pool breaker refused to move session {key} to another seat ({counts}): its loop was "
                 "judged stuck or repeating; it keeps its seat until that seat runs out.",
                 "Judge whether this loop should continue; a human message in the session, a progress verdict "
                 "of the loop guard or the owner's account-pool.py release allows the move."),
    "volume": ("High Claude volume without a human message in session {key} ({counts}).",
               "Judge whether this session's work is useful; volume never stops it."),
    "spend": ("High Claude spend rate without a human message in session {key} ({counts}).",
              "Judge whether this session's automatic work is useful; the pool holds it only on sustained "
              "request velocity."),
    "blocked": ("Claude session {key} needs a seat move but its console has kept it from moving past the "
                "bound ({counts}); the topic's input waits.",
                "Check the topic's console for a running background shell, an attached client or working "
                "subagents; finish or stop that work so the move can commit, or move the session by hand."),
    "reserve": ("Every Claude pool seat is at or below its headroom floor ({counts}); sessions now spend the "
                "reserve, most headroom first.",
                "Judge which automatic work can wait for a window reset, or ask the owner for another seat. "
                "Sessions keep running until each seat's own limit."),
}


def utc_day(seconds):
    return time.strftime("%Y-%m-%d %H:%M UTC", time.gmtime(seconds))


def login_incident(record, producer_id, receiving_scope, resource_ref):
    """A slot's login incident: revision 1 ending (or unreadable), 2 ended, 3 resolved.

    `authentication_failed` is a human-action code: the paired human is told,
    because only a person can sign in again.
    """
    detail, state = record["detail"], record["state"]
    slot = record["key"][len(LOGIN_KEY):]
    opening = record["id"] if state == "open" else detail["opening"]
    if state == "resolved":
        summary = f"Claude pool slot {slot}: its login no longer needs renewing ({record['reason']})."
        action = "None."
    elif detail.get("endsAt") is None:
        summary = (f"Claude pool slot {slot}: the end date of its login cannot be read, so it is unknown "
                   f"whether the slot can still serve sessions.")
        action = ("Check that the slot's .credentials.json exists and is private; if the login is gone, the "
                  "slot's account owner signs in again (docs/claude-credential-pool.md#login-renewal).")
    elif state == "ended" or detail.get("state") == "ended":
        summary = (f"Claude pool slot {slot}: its login may have ended (between {utc_day(detail['earliestEndAt'])} "
                   f"and {utc_day(detail['endsAt'])}); its sessions move to other slots or fail until someone "
                   f"signs in again.")
        action = ("The slot's account owner signs in again now; the operator prepares the sign-in and the person "
                  "only signs in and returns the code (docs/claude-credential-pool.md#login-renewal).")
    else:
        summary = (f"Claude pool slot {slot}: its login ends between {utc_day(detail['earliestEndAt'])} and "
                   f"{utc_day(detail['endsAt'])} ({detail['daysLeft']} days left at the earliest); after that "
                   f"the slot serves no session until someone signs in again.")
        action = ("Before then the slot's account owner signs in again; the operator prepares the sign-in and the "
                  "person only signs in and returns the code (docs/claude-credential-pool.md#login-renewal).")
    ended = state == "ended" or detail.get("state") == "ended"
    return {
        "schema": "daimon-alerts/v1", "producer_id": producer_id,
        "incident_id": "claude-pool-login-" + hashlib.sha256(f"{record['key']}/{opening}".encode()).hexdigest()[:32],
        "operation_id": alert_operation(record["key"]),
        "revision": {"open": 1, "ended": 2, "resolved": 3}[state], "receiving_scope": receiving_scope,
        "phase": "claude-pool-login", "resource_ref": resource_ref,
        "severity": "error" if ended and state != "resolved" else "warning",
        "problem_code": "authentication_failed", "summary": summary[:280], "action": action[:500],
        "source_at": record["openedAt"], "updated_at": record["at"],
        "processing_state": "resolved" if state == "resolved" else "open", "work_preserved": True}


def breaker_alerts(pool, *, after=0, producer_id=None, receiving_scope=None, resource_ref=None):
    """Durable breaker alert records after id `after`, oldest first.

    With producer_id, receiving_scope and resource_ref each record is also
    projected as a daimon-alerts/v1 IncidentInput (`incident`): one incident per
    session, tier and opening, revision 1 open and revision 2 resolved. The
    operation_id carries the session key (`alert_operation`) so the body can
    attach its own context. No tier is critical or a human-action code, so
    the receiver hands them to the daimon, not the human.
    """
    breaker_sweep(pool)
    with Transaction(pool) as db:
        login_watch(db, pool, int(time.time()))
    with closing(database(pool)) as db:
        rows = db.execute("""SELECT id,key,tier,hold,state,reason,detail,at FROM breaker_alerts WHERE id>?
                             ORDER BY id""", (int(after),)).fetchall()
    records = []
    for ident, key, tier, hold, state, reason, detail, at in rows:
        record = {"schema": BREAKER_ALERT_SCHEMA, "id": ident, "key": key, "tier": tier, "openedAt": hold,
                  "state": state, "reason": reason, "detail": json.loads(detail), "at": at}
        if producer_id is not None and tier == "login":
            record["incident"] = login_incident(record, producer_id, receiving_scope, resource_ref)
        elif producer_id is not None:
            incident = f"claude-pool-{tier}-" + hashlib.sha256(f"{key}/{hold}".encode()).hexdigest()[:32]
            counts = ", ".join(f"{name} {value}" for name, value in sorted(record["detail"].items()))
            summary, action = ALERT_TEXT[tier]
            if state != "open":
                summary, action = f"Claude pool {tier} alert for session {{key}} resolved ({reason}).", "None."
            record["incident"] = {
                "schema": "daimon-alerts/v1", "producer_id": producer_id, "incident_id": incident,
                "operation_id": alert_operation(key), "revision": 1 if state == "open" else 2,
                "receiving_scope": receiving_scope, "phase": f"claude-pool-{tier}", "resource_ref": resource_ref,
                "severity": ALERT_TIERS[tier], "problem_code": "rate_limited",
                "summary": summary.format(key=key, counts=counts)[:280], "action": action[:500],
                "source_at": hold, "updated_at": at,
                "processing_state": "open" if state == "open" else "resolved", "work_preserved": True}
        records.append(record)
    return records



def lease(pool, *, key, now=None, exclude=(), skip=(), per_slot=4, guard=False, agents=0):
    """The slot that serves one proxied session (seat proxy), pinned while usable.

    `key` is `<body>:<native session>`. A pinned slot keeps the session while it
    is eligible, not limited and has headroom; otherwise the best ranked slot
    takes it, preferring slots with fewer than `per_slot` sessions active in
    the last five hours. Slots in `exclude` (by slot name) were just refused for
    this request and move the session. Slots in `skip` are unusable for this
    request only (a token about to be refreshed, a login backoff): the request
    goes elsewhere and the session's pin stays. The result names the slot and its configuration directory;
    the proxy reads that slot's credential in place and never returns it.

    With `guard` (the pool breaker), a held session is refused, and a session
    the loop guard judged stuck (see `runaway`) is refused instead of being
    moved to another slot.

    Floating floor: a usable pinned slot whose projected headroom (the next
    PROXY_HORIZON_MINUTES, scaled by the session's running `agents`) is at or
    below FLOAT_FLOOR gives the session to a slot above the floor; with none
    above it, to one with RESERVE_STEP more points. The move happens at this
    request: nothing restarts and nothing is copied, and the request in
    flight, the turn and its subagents continue on the new seat. A stuck
    session (the breaker) keeps its seat; a valid loop floats like any session. Every move is journaled.
    """
    if not isinstance(key, str) or not LEASE_KEY.fullmatch(key):
        raise ValueError("Invalid lease key")
    now = int(time.time()) if now is None else now
    named(pool)
    refused = {a["email"] for a in pool["accounts"] if a["slot"] in set(exclude)}
    passing = {a["email"] for a in pool["accounts"] if a["slot"] in set(skip)}
    with Transaction(pool) as db:
        candidates, resets = ranked(db, pool, now, exclude=refused)
        candidates = [a for a in candidates if a["configurationDirectory"] is not None]
        pinned = db.execute("SELECT email FROM leases WHERE key=?", (key,)).fetchone()
        if pinned and pinned[0] in passing and any(a["email"] == pinned[0] for a in candidates):
            # The pinned slot is still the session's slot; only this request goes elsewhere.
            others = [a for a in candidates if a["email"] not in passing]
            if not others:
                return {"reason": "claude_subscription_pool_unavailable"}
            return {"slot": others[0]["slot"], "configurationDirectory": others[0]["configurationDirectory"],
                    "account": account_id(others[0]["email"]),
                    "moved": False, "temporary": True}
        candidates = [a for a in candidates if a["email"] not in passing]
        account = next((a for a in candidates if pinned and a["email"] == pinned[0]), None)
        moved = pinned is not None and account is None
        automatic = None
        if guard:
            row = breaker_row(db, key, now)
            if row["held_at"] is not None:
                return held_refusal(row)
            automatic = runaway(row, breaker_settings(pool), loop_state(db, key))
            reason = automatic if moved else None
            if reason:
                # Never move a stuck session: that is how it would burn the next seat.
                # The pin stays; the request waits for its own seat's reset.
                return refuse_move(db, key, reason, now, breaker_settings(pool),
                                   dict(db.execute("SELECT email,resets FROM limits WHERE resets>?", (now,)))
                                   .get(pinned[0]))
        kind, detail = ("limit", {}) if moved else (None, {})
        if account is not None and not automatic:
            floating = float_move(db, account["email"], candidates, now, minutes=PROXY_HORIZON_MINUTES,
                                  agents=agents, per_slot=per_slot)
            if floating is not None:
                account, kind, detail = floating
                moved = True
        if account is None:
            # A new or displaced session: above the floor first, then a slot under
            # its session cap, then the ranking (most headroom).
            order = {a["email"]: i for i, a in enumerate(candidates)}
            account = min(candidates, default=None, key=lambda a: (
                projected(db, a["email"], now, PROXY_HORIZON_MINUTES, agents) <= FLOAT_FLOOR,
                load(db, a["email"], now) >= per_slot, order[a["email"]]))
        floor_watch(db, pool, now)
        if account is None:
            result = {"reason": "claude_subscription_pool_unavailable"}
            if resets:
                result["resetsAt"] = min(resets)
            return result
        db.execute("""INSERT INTO leases VALUES(?,?,?) ON CONFLICT(key)
                      DO UPDATE SET email=excluded.email, last=excluded.last""", (key, account["email"], now))
        db.execute("DELETE FROM leases WHERE last<?", (now - 30 * 86400,))
        # Live load counts the session once per lease, not once per HTTP request.
        if pinned is None or moved:
            touch(db, "lease:" + key, account["email"], now)
        else:
            db.execute("UPDATE activity SET last=? WHERE native=?", (now, "lease:" + key))
        if pinned is None:
            db.execute("INSERT INTO cursor VALUES(1,?) ON CONFLICT(singleton) DO UPDATE SET email=excluded.email",
                       (account["email"],))
        if moved:
            origin = next((a["slot"] for a in pool["accounts"] if a["email"] == pinned[0]), "unknown")
            db.execute("INSERT INTO transitions(native,origin,target,reason,at) VALUES(?,?,?,?,?)",
                       ("lease:" + key, origin, account["slot"], "lease" if kind == "limit" else kind, now))
            journal(db, kind, now, key=key, origin=origin, target=account["slot"], **detail)
            return {"slot": account["slot"], "configurationDirectory": account["configurationDirectory"],
                    "account": account_id(account["email"]), "moved": True, "move": kind}
        return {"slot": account["slot"], "configurationDirectory": account["configurationDirectory"],
                "account": account_id(account["email"]), "moved": False}


# How long a quota move may stay refused by a busy console before Integradora/Alerts hears of it.
MOVE_BLOCK_ALERT_SECONDS = 15 * 60
SCOPE_VALUE = re.compile(r"[0-9a-f]{64}")


def bound_scope(profile_scope, account):
    """The console scope of a pooled session: the profile scope bound to its slot.

    The same digest as console-worker.py account_scope; kept here so a proof
    can be recomputed from what a handoff stored, not from today's profile."""
    bound = [profile_scope, account["email"], account["configurationDirectory"], account["binary"]]
    return hashlib.sha256(json.dumps(bound).encode()).hexdigest()


def clear_move_block(db, native, by, now):
    db.execute("DELETE FROM move_blocks WHERE native=?", (native,))
    resolve_alert(db, native, "blocked", by, now)


def record_session_scope(pool, native, scope, email, configurationDirectory, now=None):
    """Persist the scope of a completed pooled turn on the session's pinned slot.

    Gateway accepted this scope for the native session while it ran on this
    slot, so a later move proves the retained scope against this record
    instead of recomputing it from the current profile or Claude binary (a
    profile edit or a Claude Code update changes those, never the history).
    The record is bound to the slot and to the latest transition: any move
    makes it stale. A completed turn also ends any pending move block."""
    if str(UUID(native)) != native:
        raise ValueError("Invalid Claude session identity")
    if not isinstance(scope, str) or not SCOPE_VALUE.fullmatch(scope):
        return False
    now = int(time.time()) if now is None else now
    with Transaction(pool) as db:
        pin = db.execute("SELECT email,config FROM pins WHERE native=?", (native,)).fetchone()
        if pin is None or tuple(pin) != (email, configurationDirectory):
            return False
        transition = db.execute("SELECT max(id) FROM transitions WHERE native=?", (native,)).fetchone()[0]
        db.execute("""INSERT INTO session_scopes VALUES(?,?,?,?,?,?) ON CONFLICT(native) DO UPDATE SET
                      scope=excluded.scope, email=excluded.email, config=excluded.config,
                      transition=excluded.transition, at=excluded.at""",
                   (native, scope, email, configurationDirectory, transition, now))
        clear_move_block(db, native, "served", now)
        return True


def scope_proof(pool, native, scope, account):
    """How the retained scope is proven to belong to the pinned slot, or None.

    "recorded": a completed turn on this slot, since its last move, ran under
    exactly this scope. "handoff" (sessions without a record, written before
    records existed): the last console move onto this slot, recomputed from
    the profile scope and binary it stored at the time. Neither reads the
    current profile or binary."""
    if not isinstance(scope, str) or not SCOPE_VALUE.fullmatch(scope):
        return None
    with closing(database(pool)) as db:
        pin = db.execute("SELECT email,config FROM pins WHERE native=?", (native,)).fetchone()
        if pin is None or tuple(pin) != (account["email"], account["configurationDirectory"]):
            return None
        latest = db.execute("SELECT max(id) FROM transitions WHERE native=?", (native,)).fetchone()[0]
        recorded = db.execute("SELECT scope,email,config,transition FROM session_scopes WHERE native=?",
                              (native,)).fetchone()
        if recorded is not None and tuple(recorded) == (scope, *pin, latest):
            return "recorded"
        handoff = db.execute("SELECT transition,profile_scope,email,config,binary FROM console_handoffs WHERE native=?",
                             (native,)).fetchone()
    if (handoff is not None and latest is not None and handoff[0] == latest and handoff[1] != "sdk/v1"
            and tuple(handoff[2:4]) == tuple(pin)
            and scope == bound_scope(handoff[1], {"email": handoff[2], "configurationDirectory": handoff[3],
                                                  "binary": handoff[4]})):
        return "handoff"
    return None


def move_blocked(pool, native, reason, now=None):
    """Count how long a console keeps a needed move from committing; alert past the bound.

    The block starts at the first refusal and ends when the move commits or a
    turn completes on the session (`record_session_scope`). Past
    MOVE_BLOCK_ALERT_SECONDS one "blocked" alert opens through the breaker
    alert path (delivered to Alerts by `breaker_drain`)."""
    if str(UUID(native)) != native:
        raise ValueError("Invalid Claude session identity")
    now = int(time.time()) if now is None else now
    with Transaction(pool) as db:
        row = db.execute("SELECT since FROM move_blocks WHERE native=?", (native,)).fetchone()
        since = row[0] if row else now
        db.execute("""INSERT INTO move_blocks VALUES(?,?,?,?) ON CONFLICT(native) DO UPDATE SET
                      reason=excluded.reason, last=excluded.last""", (native, reason, since, now))
        alerted = False
        if now - since >= MOVE_BLOCK_ALERT_SECONDS:
            alerted = open_alert(db, native, "blocked", "move_" + reason, now, breaker_settings(pool),
                                 extra={"blockedReason": reason, "blockedMinutes": (now - since) // 60})
        return {"since": since, "seconds": now - since, "alerted": alerted}


def console_handoff_matches(pool, native, profile_scope, previous_scope, account):
    with closing(database(pool)) as db:
        return db.execute("""
            SELECT 1 FROM console_handoffs h JOIN pins p ON p.native=h.native
            WHERE h.native=? AND h.profile_scope=? AND h.previous_scope=?
              AND h.email=? AND h.config IS ? AND h.binary=?
              AND p.email=h.email AND p.config IS h.config AND p.binary=h.binary
              AND h.transition=(SELECT max(id) FROM transitions WHERE native=h.native)
        """, (native, profile_scope, previous_scope, account["email"],
              account["configurationDirectory"], account["binary"])).fetchone() is not None


def hand_off(pool, *, home, workspace, native, origin, target, reason="quota", now=None, authenticate=verified,
             console_scopes=None, sdk_scope=None, activeAgents=0, decision=None, transfer=None, writerGone=None):
    """Commit an offered handoff: copy the history, then move the pin, atomically per host.

    With `decision`, only the latest recorded decision for this session may
    commit, toward the slot it chose. With `transfer`, the journal row the
    worker recorded before retiring its writer closes in the same transaction
    as the pin: `committed` or `refused` with the reason.

    Whatever its reason, the move commits only through `move_gate`. A console
    move (`console_scopes`) also needs `writerGone`: its caller observed the
    console's process end.
    """
    if str(UUID(native)) != native:
        raise ValueError("Invalid Claude session identity")
    if sdk_scope is not None:
        if not re.fullmatch(r"[0-9a-f]{64}", sdk_scope):
            raise ValueError("Invalid SDK handoff scope")
        console_scopes = ("sdk/v1", sdk_scope)
    now = int(time.time()) if now is None else now
    accounts = {a["email"]: a for a in named(pool)["accounts"]}
    account = accounts.get(target)
    if not pool.get("failover") or account is None or target == origin:
        return {"reason": "claude_pinned_subscription_unavailable"}
    # The same rule as the offer, again at commit: an early move only when the
    # owner enabled it and no subagent of the session works.
    if reason == "headroom" and (not pool.get("proactiveMoves", False) or activeAgents):
        return {"reason": "claude_pool_headroom_changed"}
    with Transaction(pool) as db:
        def refused(value):
            if transfer is not None:
                db.execute("""UPDATE transfers SET step='refused', detail=?, updated=? WHERE id=? AND native=?
                              AND step IN ('decided','writer_retired')""", (value["reason"], now, transfer, native))
            return value
        held = db.execute("SELECT held_at, held_reason FROM breaker WHERE key=? AND held_at IS NOT NULL",
                          (native,)).fetchone()
        if held is not None:
            return refused({"reason": BREAKER_HELD, "held": held[1], "heldAt": held[0]})
        pin = db.execute("SELECT email,config FROM pins WHERE native=?", (native,)).fetchone()
        if pin is None or pin[0] != origin:
            # Only an exact still-current binding may move; a race already moved it.
            return refused({"reason": "claude_pinned_subscription_unavailable"})
        if decision is not None:
            latest = latest_decision(db, native)
            if (latest is None or latest["revision"] != decision or latest.get("action") != "transfer"
                    or latest.get("target") != account["slot"]):
                return refused({"reason": "claude_pool_decision_changed"})
        console = console_scopes is not None and console_scopes[0] != "sdk/v1"
        if reason == "owner" and not console:
            return refused({"reason": "claude_pool_decision_changed"})
        gated = move_gate(db, pool, native, (pin[0], pin[1], None), account, now, home=home,
                          workspace=workspace, authenticate=authenticate, console=console, writer_gone=writerGone)
        if gated is not None:
            return refused(gated)
        if reason == "headroom":
            room = round(100 * headroom(db, origin, now))
            if (room > proactive_threshold(db, origin, now, activeAgents) or recently_moved_early(db, native, now)
                    or round(100 * headroom(db, target, now)) - room < 15):
                return refused({"reason": "claude_pool_headroom_changed"})
        try:
            source_root = config_root(pin[1], home)
            target_root = config_root(account["configurationDirectory"], home)
            # The pin is on the origin (checked above, in this transaction):
            # a diverged copy on the target has no writer of this session.
            export_session(source_root, target_root, workspace, native, unpinned_target=True, now=now)
        except (OSError, ValueError, HistoryConflict):
            return refused({"reason": "claude_continuation_history_unverified"})
        db.execute("UPDATE pins SET email=?, config=?, binary=? WHERE native=?",
                   (target, account["configurationDirectory"], pool["binary"], native))
        origin_slot = accounts[origin]["slot"] if origin in accounts else "retired"
        transition = db.execute("INSERT INTO transitions(native,origin,target,reason,at) VALUES(?,?,?,?,?)",
                                (native, origin_slot, account["slot"],
                                 reason if reason in {"quota", "expired", "auth", "headroom", "separate", "owner"}
                                 else "quota", now)).lastrowid
        if console_scopes is not None:
            profile_scope, previous_scope = console_scopes
            db.execute("INSERT OR REPLACE INTO console_handoffs VALUES(?,?,?,?,?,?,?)",
                       (native, transition, profile_scope, previous_scope, target,
                        account["configurationDirectory"], pool["binary"]))
        else:
            db.execute("DELETE FROM console_handoffs WHERE native=?", (native,))
        if transfer is not None:
            db.execute("""UPDATE transfers SET step='committed', transition=?, updated=? WHERE id=? AND native=?
                          AND step IN ('decided','writer_retired')""", (transition, now, transfer, native))
        clear_move_block(db, native, "moved", now)
        touch(db, native, target, now)
        return account_result(account, pool["binary"], handedOff=True)


def account_id(email):
    """The opaque name of an account. It stays with it where a slot is renamed or
    its directory moves; a caller takes it with the slot, before it sends."""
    return hashlib.sha256(email.encode()).hexdigest()


def account_email(pool, account):
    return next((a["email"] for a in pool["accounts"] if account_id(a["email"]) == account), None)


# Open notices kept of one account and cause; past them, those that end first go.
NOTICES = 100


def adopt_limit(db, email, now):
    """An earlier release wrote a limit without a cause: it is a notice of its
    own, which no correction of another one takes away."""
    limit = db.execute("SELECT resets FROM limits WHERE email=? AND resets>?", (email, now)).fetchone()
    known = db.execute("SELECT max(until) FROM exclusions WHERE email=? AND corrected IS NULL", (email,)).fetchone()[0]
    if limit and limit[0] > (known or 0):
        db.execute("INSERT INTO exclusions(email,cause,until,at,facts,reading) VALUES(?,'unknown',?,?,'{}',?)",
                   (email, limit[0], now, str(uuid4())))


def exclude(db, pool, email, cause, until, at, now, reading, **facts):
    """Keep an account out until then, with its cause: the one writer of `limits`.

    `plan`: the plan refused. `paid`: paid use was consumed. Each `reading` (its
    id) is one notice, whose number names it for good; the same reading told
    again is the same notice, also once it was corrected. The account is out
    until the last of its notices that were not corrected ends.
    """
    if type(until) is not int or until <= now:
        return
    adopt_limit(db, email, now)
    first = db.execute("SELECT 1 FROM exclusions WHERE email=? AND cause=? AND corrected IS NULL AND until>?",
                       (email, cause, now)).fetchone() is None
    added = db.execute("INSERT OR IGNORE INTO exclusions(email,cause,until,at,facts,reading) VALUES(?,?,?,?,?,?)",
                       (email, cause, until, at, json.dumps(facts, sort_keys=True), reading))
    if not added.rowcount:
        return
    if first:
        journal(db, "excluded", now, key=owner_slot_name(pool, email), notice=added.lastrowid, cause=cause, until=until,
                **facts)
    db.execute("DELETE FROM exclusions WHERE until<?", (now - 30 * 86400,))
    db.execute("""DELETE FROM exclusions WHERE id IN (SELECT id FROM exclusions WHERE email=? AND cause=?
                  AND corrected IS NULL ORDER BY until DESC, id DESC LIMIT -1 OFFSET ?)""", (email, cause, NOTICES))
    db.execute("""INSERT INTO limits VALUES(?,?) ON CONFLICT(email)
                  DO UPDATE SET resets=MAX(limits.resets, excluded.resets)""", (email, until))


def correct(pool, notice, *, by, why, now=None):
    """The owner takes back one wrong notice of paid use, of one account.

    A refusal of the plan and every other notice stay, also one of paid use
    that came later: the account is out until the last of them ends.
    """
    now = int(time.time()) if now is None else now
    if not all(isinstance(text, str) and text.strip() and len(text) <= 300 for text in (by, why)):
        raise ValueError("A correction says who made it and why")
    with Transaction(pool) as db:
        row = db.execute("""SELECT email FROM exclusions WHERE id=? AND cause='paid' AND corrected IS NULL
                            AND until>?""", (notice, now)).fetchone()
        if row is None:
            raise ValueError("No open notice of paid use has that number")
        email = row[0]
        adopt_limit(db, email, now)
        db.execute("UPDATE exclusions SET corrected=? WHERE id=?", (now, notice))
        left = db.execute("SELECT max(until) FROM exclusions WHERE email=? AND corrected IS NULL AND until>?",
                          (email, now)).fetchone()[0]
        db.execute("UPDATE limits SET resets=? WHERE email=?", (left or now, email))
        slot = owner_slot_name(pool, email)
        journal(db, "exclusion_corrected", now, key=slot, notice=notice, by=by, why=why)
        return {"notice": notice, "slot": slot, "limitedUntil": left}


def record_limit(pool, native, resets_at):
    # A rejection without a proven reset cannot invent one.
    now = int(time.time())
    if type(resets_at) is not int or resets_at <= now:
        return
    with Transaction(pool) as db:
        pin = db.execute("SELECT email FROM pins WHERE native=?", (native,)).fetchone()
        if pin is not None:
            exclude(db, pool, pin[0], "plan", resets_at, now, now, str(uuid4()), refused=True)


def slot_for_directory(pool, directory):
    """The pool account whose credentials live in this configuration directory, or None."""
    try:
        wanted = os.path.realpath(directory)
    except (TypeError, ValueError):
        return None
    return next((account for account in pool["accounts"] if account.get("configurationDirectory")
                 and os.path.realpath(account["configurationDirectory"]) == wanted), None)


def fraction(value):
    return value if type(value) in (int, float) and 0 <= value <= 10 else None


def moment(value):
    return value if type(value) is int and value > 0 else None


def record_window(db, email, window, utilization, resets, status, at, now):
    """What the provider said of one window of the plan, as it said it."""
    db.execute("""INSERT INTO usage VALUES(?,?,?,?,?,?) ON CONFLICT(email, window) DO UPDATE SET
                  utilization=excluded.utilization, resets=excluded.resets, status=excluded.status,
                  observed=excluded.observed WHERE excluded.observed>=usage.observed""",
               (email, window, utilization, resets, status, at))
    # One burn sample a minute at most: the seat proxy observes every
    # request, and samples seconds apart would crowd out the rate. A
    # reading within the minute updates that sample's value (a rate
    # read from it errs high, never low).
    recent = None if utilization is None else db.execute(
        """SELECT rowid FROM usage_history WHERE email=? AND window=? AND observed>? AND observed<=?
           AND resets IS ? ORDER BY observed DESC LIMIT 1""",
        (email, window, at - BURN_SAMPLE_SECONDS, at, resets)).fetchone()
    if recent is not None:
        db.execute("UPDATE usage_history SET utilization=max(utilization, ?) WHERE rowid=?", (utilization, recent[0]))
    elif utilization is not None:
        db.execute("INSERT INTO usage_history VALUES(?,?,?,?,?)", (email, window, utilization, resets, at))
        db.execute("""DELETE FROM usage_history WHERE email=? AND window=? AND observed NOT IN
                      (SELECT observed FROM usage_history WHERE email=? AND window=?
                       ORDER BY observed DESC LIMIT ?)""", (email, window, email, window, BURN_SAMPLES))
    if status == "rejected" and resets is not None and resets > now:
        note_hit(db, email, window, resets, now)


def provider_reading(reading, at):
    """What one reading of the provider says, as it came: Claude's `rate_limit_info`,
    or `{"status": HTTP status, "headers": [[name, value], ...]}` of an answer.

    Three facts are kept apart: the plan `refused`, paid use is `permitted`, and
    paid use was `consumed`. Only the first and the last take an account out.
    Claude Code 2.1 says that it was consumed in three ways: it served what the
    plan refused (`isUsingOverage`), it is in use (`overageInUse`, also where the
    first is false), or it is what the reading is about (`overage`).
    """
    windows = {}
    if "headers" in reading:
        headers = {str(k).lower(): v for k, v in reading["headers"]}
        said = {k[len(UNIFIED):]: v for k, v in headers.items() if k.startswith(UNIFIED)}
        for prefix, window in HEADER_WINDOWS.items():
            if said.get(prefix + "-status") in STATUSES:
                windows[window] = (fraction(number(said.get(prefix + "-utilization"), float)),
                                   moment(number(said.get(prefix + "-reset"), int)), said[prefix + "-status"])
        resets = moment(number(said.get("reset"), int))
        if resets is None and reading.get("status") == 429:
            after = number(headers.get("retry-after"), int)
            resets = at + after if after and after > 0 else None
        permitted = said.get("overage-status") in ("allowed", "allowed_warning")
        info = {"status": said.get("status"), "rateLimitType": said.get("representative-claim"), "resetsAt": resets,
                "overageInUse": said.get("overage-in-use") == "true",
                "isUsingOverage": said.get("status") == "rejected" and permitted and reading.get("status") != 429}
    else:
        info = reading
        permitted = info.get("overageStatus") in ("allowed", "allowed_warning")
        if info.get("rateLimitType") in WINDOWS and info.get("status") in STATUSES:
            windows[info["rateLimitType"]] = (fraction(info.get("utilization")), moment(info.get("resetsAt")), info["status"])
    window, resets = info.get("rateLimitType"), moment(info.get("resetsAt"))
    consumed = info.get("isUsingOverage") is True or info.get("overageInUse") is True or window == "overage"
    refused = info.get("status") == "rejected" or any(status == "rejected" for *_, status in windows.values())
    dated = resets if resets is not None and resets > at else None
    ends = [until for _, until, status in windows.values() if status == "rejected" and until is not None]
    if info.get("status") == "rejected" and window != "overage" and dated:
        ends.append(dated)
    return {"windows": windows, "facts": {"refused": refused, "permitted": permitted, "consumed": consumed},
            "plan": max(ends, default=None),
            "paid": None if not consumed else dated if window in WINDOWS and dated else at + PAID_USE_SECONDS}


STATUSES = ("allowed", "allowed_warning", "rejected")


def number(value, kind):
    try:
        return kind(value)
    except (TypeError, ValueError):
        return None


def observe(pool, account, reading, *, at=None, now=None, ident=None):
    """Record one reading of the provider for the account that was asked.

    The caller hands it as it came, when it reads it, with the `account_id` it
    took with the slot. What it means is decided here alone: the plan's windows
    as reported, whether the account is out and until when, in one transaction
    with the journal. `ident` is what the caller calls this reading: one that is
    told again by it changes nothing. Without it, each call is another reading.
    `recorded` is False where the pool has no such account now.
    """
    return observe_all(pool, [{"account": account, "reading": reading, "at": at, "id": ident}], now=now)[0]


def observe_all(pool, readings, *, now=None):
    """`observe` for several, all of them or none in one transaction."""
    now, results, seen = int(time.time()) if now is None else now, [], False
    with Transaction(pool) as db:
        for told in readings:
            at, ident, reading = told.get("at"), told.get("id"), told["reading"]
            at = min(at, now) if type(at) is int and at > 0 else now
            ident = ident if isinstance(ident, str) and 0 < len(ident) <= 200 else str(uuid4())
            said = provider_reading(reading if isinstance(reading, dict) else {}, at)
            until = max((end for end in (said["plan"], said["paid"]) if end is not None and end > now), default=None)
            email = account_email(pool, told["account"])
            results.append({"recorded": email is not None, **said["facts"], "until": until})
            if email is None:
                continue
            for window, (utilization, resets, status) in said["windows"].items():
                record_window(db, email, window, utilization, resets, status, at, now)
            exclude(db, pool, email, "plan", said["plan"], at, now, ident, **said["facts"])
            exclude(db, pool, email, "paid", said["paid"], at, now, ident, **said["facts"])
            seen = seen or bool(said["windows"] or until)
        if seen:
            floor_watch(db, pool, now)
    return results


def record_usage(pool, native, observations, now=None, directory=None):
    """Store provider-reported window usage for the slot bound to this session.

    A console names its own configuration directory: the slot it actually runs
    on, which can differ from the pin while a move is being committed.
    """
    now = int(time.time()) if now is None else now
    rows = []
    for item in observations if isinstance(observations, list) else []:
        if not isinstance(item, dict) or item.get("window") not in WINDOWS \
                or item.get("status") not in ("allowed", "allowed_warning", "rejected"):
            continue
        rows.append((item["window"], fraction(item.get("utilization")), moment(item.get("resetsAt")), item["status"]))
    if not rows:
        return
    if directory:
        account = slot_for_directory(pool, directory)
        if account is None:
            return
        pin = (account["email"],)
    elif not isinstance(native, str) or str(UUID(native)) != native:
        return
    with Transaction(pool) as db:
        if not directory:
            pin = db.execute("SELECT email FROM pins WHERE native=?", (native,)).fetchone()
        if pin is None:
            return
        for row in rows[-32:]:
            record_window(db, pin[0], *row, now, now)
            if row[3] == "rejected":
                exclude(db, pool, pin[0], "plan", row[2], now, now, str(uuid4()), refused=True)
        floor_watch(db, pool, now)
    return True


def note_hit(db, email, window, resets, now):
    """Count one limit hit per slot and reset, however many sources report it. No content."""
    db.execute("INSERT OR IGNORE INTO limit_hits VALUES(?,?,?,?)", (email, resets, window, now))


def usage_tokens(usage):
    if not isinstance(usage, dict):
        return 0
    return sum(usage.get(key) or 0 for key in ("input_tokens", "output_tokens", "cache_creation_input_tokens",
                                               "cache_read_input_tokens") if type(usage.get(key) or 0) is int)


def limit_waste(pool, day=None, *, roots=(), threshold=0.05):
    """Counters for one UTC day, from records only (no model call, no content read out).

    hits: limit refusals per slot and window. wastedTokens: for each refusal in a
    transcript, what the next answered request of that conversation had to
    send again or rebuild (input plus cache writes). totalTokens: every answered
    request that day. headroomMoves: early moves recorded by the broker.
    """
    day = day or time.strftime("%Y-%m-%d", time.gmtime())
    start = calendar.timegm(time.strptime(day, "%Y-%m-%d"))
    end = start + 86400
    named(pool)
    slot_of = {a["email"]: a["slot"] for a in pool["accounts"]}
    with closing(database(pool)) as db:
        hits = [{"slot": slot_of.get(email, "retired"), "window": window}
                for email, window in db.execute("SELECT email, window FROM limit_hits WHERE at>=? AND at<?",
                                                (start, end))]
        moves = dict(db.execute("SELECT reason, COUNT(*) FROM transitions WHERE at>=? AND at<? GROUP BY reason",
                                (start, end)))
    folders = [Path(a["configurationDirectory"]) / "projects" for a in pool["accounts"]
               if a.get("configurationDirectory")] + [Path(root) for root in roots]
    seen, total, wasted, refusals = set(), 0, 0, 0
    for folder in folders:
        for path in folder.rglob("*.jsonl") if folder.is_dir() else []:
            try:
                if path.is_symlink() or path.stat().st_mtime < start:
                    continue
                lines = path.read_text(errors="replace").splitlines()
            except OSError:
                continue
            pending = False
            for line in lines:
                try:
                    row = json.loads(line)
                except ValueError:
                    continue
                if not isinstance(row, dict) or row.get("type") != "assistant":
                    continue
                stamp = row.get("timestamp")
                try:
                    at = calendar.timegm(time.strptime(stamp[:19], "%Y-%m-%dT%H:%M:%S"))
                except (TypeError, ValueError):
                    continue
                if not start <= at < end:
                    continue
                if row.get("error") == "rate_limit":
                    refusal = (row.get("uuid"), "refusal")
                    if refusal not in seen:
                        seen.add(refusal)
                        refusals += 1
                    pending = True
                    continue
                usage = (row.get("message") or {}).get("usage") if isinstance(row.get("message"), dict) else None
                key = (row.get("uuid") or row.get("requestId"), "answer")
                if usage is None or key in seen:
                    continue
                seen.add(key)
                total += usage_tokens(usage)
                if pending:
                    wasted += (usage.get("input_tokens") or 0) + (usage.get("cache_creation_input_tokens") or 0)
                    pending = False
    share = wasted / total if total else 0.0
    by_slot = {}
    for hit in hits:
        by_slot[hit["slot"]] = by_slot.get(hit["slot"], 0) + 1
    return {"day": day, "hits": len(hits), "hitsBySlot": by_slot, "transcriptRefusals": refusals,
            "wastedTokens": wasted, "totalTokens": total, "share": round(share, 4),
            "overThreshold": share > threshold, "threshold": threshold, "moves": moves}


# Claude Code refreshes a login only within five minutes of its expiry (or
# after it); earlier it reports the refresh as not needed. Run this often
# (every two minutes) and act only inside that window.
REFRESH_DUE = 5 * 60


def token_expiry(directory):
    """Only the expiry time of a slot's login, in seconds; None when unreadable. Never the token."""
    try:
        data = json.loads(private_file(Path(directory) / ".credentials.json", limit=65536))
        expires = data["claudeAiOauth"]["expiresAt"]
    except (OSError, ValueError, KeyError, TypeError):
        return None
    return expires / 1000 if type(expires) in (int, float) else None


# A slot's login itself ends: Claude Code stores that end as
# claudeAiOauth.refreshTokenExpiresAt (30 days after the sign-in) and access
# refreshes do not move it. Claude Code 2.1.354 says the sign-in "ends between"
# a date three days before it and that date, so the earliest end is the one
# that counts. Only a person signing in again moves it (docs/claude-credential-pool.md#login-renewal).
LOGIN_END_MARGIN = 3 * 86400
LOGIN_WARN = 5 * 86400
LOGIN_KEY = "pool-login-"


def login_end(directory):
    """The latest end of a slot's login in whole seconds; None when unreadable. Never the token.

    Anything but a finite positive number (1e999 reads as infinity) is unreadable.
    """
    try:
        data = json.loads(private_file(Path(directory) / ".credentials.json", limit=65536))
        end = data["claudeAiOauth"]["refreshTokenExpiresAt"]
        if type(end) not in (int, float) or not 0 < end < 2 ** 53:
            return None
        return int(end // 1000)
    except (OSError, ValueError, KeyError, TypeError, OverflowError):
        return None


def login_status(account, now):
    """One slot's login: state ok | ending | ended | unreadable, with its end dates and days left.

    `ending` starts LOGIN_WARN before the earliest end. An unreadable date is never ok.
    """
    end = login_end(account["configurationDirectory"])
    if end is None:
        return {"state": "unreadable", "endsAt": None, "earliestEndAt": None, "daysLeft": None}
    earliest = end - LOGIN_END_MARGIN
    state = "ended" if earliest <= now else "ending" if earliest - now <= LOGIN_WARN else "ok"
    return {"state": state, "endsAt": end, "earliestEndAt": earliest,
            "daysLeft": round((earliest - now) / 86400, 1)}


def login_opening(db, key):
    """The current opening of a slot's login incident: (its breaker_alerts id, its time, endsAt it recorded)."""
    row = db.execute("""SELECT a.id, a.hold, a.detail FROM breaker_open o JOIN breaker_alerts a
                        ON a.key=o.key AND a.tier='login' AND a.state='open'
                        WHERE o.key=? AND o.tier='login' ORDER BY a.id DESC LIMIT 1""", (key,)).fetchone()
    return (row[0], row[1], json.loads(row[2]).get("endsAt")) if row else (None, None, None)


def login_record(db, key, hold, state, reason, detail, now):
    """Every revision of one opening keeps its opening time (`hold`), the incident's source_at."""
    db.execute("""INSERT INTO breaker_alerts(key,tier,hold,state,reason,detail,at)
                  VALUES(?,'login',?,?,?,?,?)""", (key, hold, state, reason, json.dumps(detail, sort_keys=True), now))


def login_resolve(db, key, opening, hold, reason, now):
    db.execute("DELETE FROM breaker_open WHERE key=? AND tier='login'", (key,))
    login_record(db, key, hold, "resolved", reason, {"opening": opening}, now)


def login_watch(db, pool, now):
    """One login incident per slot, opened LOGIN_WARN before its earliest end or when the date is unreadable.

    Each opening is its own incident: its id comes from the opening's durable
    breaker_alerts row id, which later revisions carry as `opening`. It is
    resolved when the end date moves (a person signed in again), when the slot
    leaves the pool (`expiresAt`) before its login can end, or when the slot is
    removed. An unreadable reading never resolves an open incident of a slot
    that stays, so a file caught mid-write cannot close and reopen it.
    """
    watched = set()
    for account in named(pool)["accounts"]:
        if account["configurationDirectory"] is None:
            continue
        key = LOGIN_KEY + account["slot"]
        watched.add(key)
        status = login_status(account, now)
        opening, hold, recorded = login_opening(db, key)
        leaves = account.get("expiresAt", float("inf"))
        # The slot is gone before its login can end: retired, or leaving before the earliest end.
        leaving = leaves <= now or (status["earliestEndAt"] is not None and leaves <= status["earliestEndAt"])
        needed = not leaving and status["state"] in ("unreadable", "ending", "ended")
        if opening is not None:
            moved = status["state"] != "unreadable" and status["endsAt"] != recorded
            if moved or leaving or (status["state"] == "ok" and not needed):
                login_resolve(db, key, opening, hold, ("login_readable" if recorded is None else "login_renewed")
                              if moved else "slot_leaves", now)
                opening = None
        detail = {"slot": account["slot"], "state": status["state"], "endsAt": status["endsAt"],
                  "earliestEndAt": status["earliestEndAt"], "daysLeft": status["daysLeft"]}
        if opening is None and needed:
            db.execute("INSERT INTO breaker_open VALUES(?,?,?)", (key, "login", now))
            login_record(db, key, now, "open", "login_" + status["state"], detail, now)
        elif opening is not None and status["state"] == "ended" and not db.execute(
                """SELECT 1 FROM breaker_alerts WHERE key=? AND tier='login' AND id>=?
                   AND reason='login_ended'""", (key, opening)).fetchone():
            # Passing the earliest end raises the same opening once.
            login_record(db, key, hold, "ended", "login_ended", {**detail, "opening": opening}, now)
    for (key,) in db.execute("SELECT key FROM breaker_open WHERE tier='login'").fetchall():
        if key not in watched:
            opening, hold, _ = login_opening(db, key)
            login_resolve(db, key, opening, hold, "slot_removed", now)


def refresh_idle(pool, *, due=REFRESH_DUE, now=None, run=subprocess.run, home=None):
    """Keep idle slots' logins fresh with Claude Code itself.

    Bodies served by the seat proxy never run Claude Code in a slot, so a slot
    they alone use would let its access token lapse. For each slot whose token
    expires within `due` seconds (or has expired), run one minimal Claude Code
    request in that slot's configuration directory, with no hooks and no MCP
    servers; Claude Code refreshes its own login first, under its own lock.
    The proxy and this command never refresh a token themselves. A slot with
    no readable login is reported and left alone.
    """
    now = time.time() if now is None else now
    home = home or str(Path.home())
    results = []
    for account in pool["accounts"]:
        directory = account.get("configurationDirectory")
        if not directory or not eligible(account, int(now), False):
            continue
        before = token_expiry(directory)
        if before is None:
            results.append({"slot": account["slot"], "action": "no_login"})
            continue
        if before - now > due:
            results.append({"slot": account["slot"], "action": "not_due"})
            continue
        env = {"HOME": home, "PATH": "/usr/bin:/bin", "CLAUDE_CONFIG_DIR": directory,
               "DISABLE_AUTOUPDATER": "1", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1"}
        try:
            run([pool["binary"], "-p", "Reply with the single word: ok", "--model", "haiku",
                 "--max-turns", "1", "--no-session-persistence", "--tools", "",
                 "--strict-mcp-config", "--settings", '{"disableAllHooks":true}'],
                env=env, cwd=home, capture_output=True, timeout=120, check=False)
        except (OSError, subprocess.TimeoutExpired):
            pass
        after = token_expiry(directory)
        results.append({"slot": account["slot"], "action": "refreshed" if after and after - now > due
                        else "still_expiring"})
    return {"slots": results}


def transcript_reading(row):
    """(the provider's reading, when) of a typed refusal in a Claude transcript row, or None.

    Only the structured limit Claude records with its refusal counts; prompt or
    reply text never does. A subagent's refusal limits the same account.
    """
    if not isinstance(row, dict) or row.get("type") != "assistant" or row.get("error") != "rate_limit":
        return None
    info = row.get("quotaLimits")
    if not isinstance(info, dict):
        params = row.get("apiErrorParams")
        info = params.get("rate_limit_info") if isinstance(params, dict) else None
    if not isinstance(info, dict) or info.get("status") != "rejected":
        return None
    try:
        at = int(datetime.fromisoformat(row["timestamp"].replace("Z", "+00:00")).timestamp())
    except (KeyError, AttributeError, ValueError):
        at = None
    return info, at


def record_transcript_limit(pool, row, *, directory=None, account=None, now=None):
    """Record a typed refusal, also when no Gateway turn is collecting it.

    It is of the `account` its turn was given; else of the one the session was
    pinned to in that directory; else of the one whose directory it is now.
    """
    found = transcript_reading(row)
    if found is None:
        return False
    if account is None:
        native = row.get("sessionId")
        with closing(database(pool)) as db:
            pin = db.execute("SELECT email, config FROM pins WHERE native=?", (native,)).fetchone() \
                if isinstance(native, str) else None
        if pin and (not directory or pin[1] and os.path.realpath(pin[1]) == os.path.realpath(directory)):
            account = account_id(pin[0])
        else:
            slot = slot_for_directory(pool, directory) if directory else None
            if slot is None:
                return False
            account = account_id(slot["email"])
    reading, at = found
    told = observe(pool, account, reading, at=at, now=now, ident=row.get("uuid"))
    return told["recorded"] and told["until"] is not None


def report(pool, *, now=None, verify=False, home=None, authenticate=auth_status, profile=None):
    """Per-slot usage and state. Contains slot names only, never accounts.

    With a canonical `profile`, each slot also reports whether what it would
    add to a session (settings, plugins, local skills, MCP servers) drifted.
    """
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
                # Each cause with its number; one of paid use can be corrected (`correct`).
                entry["limitedBy"] = [{"notice": notice, "cause": cause, "at": at, "until": until, **json.loads(facts)}
                                      for notice, cause, at, until, facts in db.execute(
                    """SELECT id, cause, at, until, facts FROM exclusions WHERE email=? AND corrected IS NULL
                       AND until>? ORDER BY id""", (email, now))]
            for field in ("drainingAt", "expiresAt"):
                if field in account:
                    entry[field] = account[field]
            if account["configurationDirectory"] is not None:
                # The login's own end, from the same reading as the login incident.
                entry["loginEnd"] = login_status(account, now)
                if entry["loginEnd"]["state"] == "ended" and state == "available":
                    entry["state"] = "login_required"
            if profile is not None and account["configurationDirectory"] is not None:
                drift = profile_drift(profile, account["configurationDirectory"])
                entry["profile"] = "drift" if drift else "in_sync"
                if drift:
                    entry["profileDrift"] = drift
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
        transfers = [dict(zip(("origin", "target", "decision", "step", "detail", "started", "updated"), row))
                     for row in db.execute("""SELECT origin,target,decision,step,detail,started,updated
                                              FROM transfers ORDER BY id DESC LIMIT 20""")]
        held = held_sessions(db)
        # Sessions the loop guard judged stuck: they keep their seats (the pool breaker).
        stuck = [{"key": key, "decision": decision, "since": at} for key, decision, at in db.execute(
            "SELECT key, decision, at FROM breaker_loops WHERE verdict='stuck' ORDER BY at")]
        alerting = [{"key": key, "tier": tier, "since": at} for key, tier, at in db.execute(
            "SELECT key, tier, opened FROM breaker_open ORDER BY opened")]
        entries = journal_entries(db, limit=20)
        reserve = db.execute("SELECT opened FROM breaker_open WHERE key=? AND tier='reserve'",
                             (POOL_KEY,)).fetchone()
    floor = {"percent": FLOAT_FLOOR, "reserve": reserve is not None,
             "aboveFloor": [s["slot"] for s in slots if s["headroom"] * 100 > FLOAT_FLOOR
                            and s["state"] in ("available", "login_required")]}
    if reserve is not None:
        floor["reserveSince"] = reserve[0]
    result = {"observedAt": now, "failover": pool.get("failover", False), "slots": slots,
              "floor": floor, "recentJournal": entries,
              "recentTransitions": transitions, "recentTransfers": transfers,
              "decisionSchema": DECISION_SCHEMA, "breaker": breaker_settings(pool),
              "heldSessions": held, "openBreakerAlerts": alerting, "stuckSessions": stuck}
    if profile is not None:
        result["profileConsistent"] = all(s.get("profile") != "drift" for s in slots)
    return result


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


def capacity_status(pool, *, native, home, workspace, original, now=None, authenticate=verified):
    """Capacity targets for one native session; never moves a pin.

    Returns the slot pinned to the session and, when the owner enabled
    failover and that slot is limited or expired, the broker's recorded quota
    decision and the slot it chose (the same decision `select` offers). A legacy session without a pin
    is bound to the original profile account, as `select` treats it.
    """
    if str(UUID(native)) != native:
        raise ValueError("Invalid Claude session identity")
    now = int(time.time()) if now is None else now
    accounts = {a["email"]: a for a in named(pool)["accounts"]}
    with Transaction(pool) as db:
        pin = db.execute("SELECT email,config,binary FROM pins WHERE native=?", (native,)).fetchone()
        if pin is None:
            pin = original["email"], original["configurationDirectory"], original["binary"]
        email, config, binary = pin
        account = accounts.get(email)
        result = {"pinned": {"email": email, "configurationDirectory": config, "binary": binary,
                             "slot": account["slot"] if account else None}}
        held = db.execute("SELECT held_at, held_reason FROM breaker WHERE key=? AND held_at IS NOT NULL",
                          (native,)).fetchone()
        if held is not None:
            result["held"] = {"reason": held[1], "heldAt": held[0]}
        limited = db.execute("SELECT 1 FROM limits WHERE email=? AND resets>?", (email, now)).fetchone()
        expired = account is None or account.get("expiresAt", float("inf")) <= now
        if pool.get("failover") and (limited or expired):
            # The same recorded decision a resumed turn's worker will commit.
            decided = decide_on(db, pool, native, now, home=home, workspace=workspace,
                                authenticate=authenticate, pinned_email=email,
                                pinned_state=pinned_state(account, limited, now))
            result["decision"] = decided
            if decided["action"] == "transfer":
                target = next(a for a in accounts.values() if a["slot"] == decided["target"])
                result["failover"] = account_result(target, pool["binary"])
    return result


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
    profile = canonical_profile(pool, pool_path)
    if profile is not None:
        copy_profile(profile, base)
    return {"slot": slot, "configurationDirectory": str(base),
            "profile": "synced" if profile is not None else "unconfigured"}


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
    profile = canonical_profile(pool, pool_path)
    if profile is not None:
        copy_profile(profile, directory)
    return {"slot": slot, "enrolled": True, "plan": auth.get("subscriptionType"),
            "profile": "synced" if profile is not None else "unconfigured"}


def profile_directory(pool, pool_path):
    """The canonical profile: `profileDirectory` or `claude-profile` beside the pool file."""
    return Path(pool.get("profileDirectory") or Path(pool_path).parent / "claude-profile")


def relocated(value, source, target):
    """Rewrite absolute paths a plugin index records under one config root to another."""
    if isinstance(value, dict):
        return {key: relocated(item, source, target) for key, item in value.items()}
    if isinstance(value, list):
        return [relocated(item, source, target) for item in value]
    if isinstance(value, str) and (value == source or value.startswith(source + "/")):
        return target + value[len(source):]
    return value


def profile_json(root, name, target):
    """A profile file as the target would hold it; None when absent."""
    path = Path(root) / name
    if not path.is_file():
        return None
    value = relocated(json.loads(path.read_text()), str(root), str(target))
    if name == "plugins/known_marketplaces.json" and isinstance(value, dict):
        # Refresh times differ per slot without changing what a session loads.
        value = {key: {k: v for k, v in item.items() if k != "lastUpdated"} if isinstance(item, dict) else item
                 for key, item in value.items()}
    return value


def profile_units(root):
    """Installed plugin versions and marketplaces by relative name."""
    units = {}
    cache = Path(root) / "plugins" / "cache"
    for market in sorted(cache.iterdir()) if cache.is_dir() else ():
        for plugin in sorted(market.iterdir()) if market.is_dir() else ():
            units[f"plugins/cache/{market.name}/{plugin.name}"] = plugin
    markets = Path(root) / "plugins" / "marketplaces"
    for market in sorted(markets.iterdir()) if markets.is_dir() else ():
        units[f"plugins/marketplaces/{market.name}"] = market
    return {name: path for name, path in units.items() if not path.name.startswith(".profile-")}


def tree_digest(path):
    hasher = hashlib.sha256()
    for root, dirs, files in os.walk(path):
        dirs.sort()
        for name in sorted(files):
            item = Path(root) / name
            hasher.update(str(item.relative_to(path)).encode() + b"\0")
            hasher.update(os.readlink(item).encode() if item.is_symlink() else item.read_bytes())
    return hasher.hexdigest()


def same_unit(name, source, target):
    if not target.exists():
        return False
    # A marketplace is a catalog clone the provider refreshes; only its presence
    # reaches a session. Installed plugin versions must match byte for byte.
    return name.startswith("plugins/marketplaces/") or tree_digest(source) == tree_digest(target)


def profile_extras(directory):
    """Account-local sources that would reach a session; names only."""
    root = Path(directory)
    extras = [name for name in PROFILE_EXTRAS if (root / name).exists()]
    skills = root / "skills"
    if skills.is_dir():
        extras += [f"skills/{p.name}" for p in sorted(skills.iterdir()) if p.name not in PROVIDER_SKILLS]
    try:
        if json.loads((root / ".claude.json").read_text()).get("mcpServers"):
            extras.append("mcpServers")
    except (OSError, ValueError, AttributeError):
        pass
    return extras


def profile_drift(profile, directory):
    """Names of profile items where a slot differs from the canonical profile."""
    profile, target = Path(profile), Path(directory)
    drift = [name for name in PROFILE_FILES
             if profile_json(profile, name, target) != profile_json(target, name, target)]
    expected, present = profile_units(profile), profile_units(target)
    drift += [name for name, path in expected.items() if not same_unit(name, path, target / name)]
    drift += [name for name in present if name not in expected]
    return drift + [f"extra:{name}" for name in profile_extras(target)]


def atomic_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    fd, temporary = tempfile.mkstemp(dir=path.parent, prefix=".profile-")
    try:
        with os.fdopen(fd, "w") as out:
            json.dump(value, out, indent=2)
        os.chmod(temporary, 0o600)
        os.replace(temporary, path)
    except BaseException:
        Path(temporary).unlink(missing_ok=True)
        raise


def copy_profile(source, directory):
    """Make a config directory hold exactly the profile at `source`.

    Writes only profile items; credentials, account state and history are never
    read or written. A replaced plugin tree is swapped in whole, so a running
    session sees either the previous or the new version.
    """
    source, target = Path(source), Path(directory)
    target.mkdir(parents=True, exist_ok=True, mode=0o700)
    changed = []
    for name in PROFILE_FILES:
        value = profile_json(source, name, target)
        if value == profile_json(target, name, target):
            continue
        if value is None:
            (target / name).unlink()
        else:
            raw = relocated(json.loads((source / name).read_text()), str(source), str(target))
            atomic_json(target / name, raw)
        changed.append(name)
    expected, present = profile_units(source), profile_units(target)
    for name, path in expected.items():
        if same_unit(name, path, target / name):
            continue
        place = target / name
        place.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        staged = place.with_name(f".profile-{place.name}-{os.getpid()}")
        shutil.rmtree(staged, ignore_errors=True)
        shutil.copytree(path, staged, symlinks=True)
        retired = place.with_name(f".profile-retired-{place.name}-{os.getpid()}")
        if place.exists():
            os.replace(place, retired)
        os.replace(staged, place)
        shutil.rmtree(retired, ignore_errors=True)
        changed.append(name)
    for name in present:
        if name not in expected:
            shutil.rmtree(target / name)
            changed.append(name)
    extras = [name for name in profile_extras(target) if name != "mcpServers"]
    if extras:
        aside = target / ".profile-quarantine" / str(int(time.time()))
        aside.mkdir(parents=True, exist_ok=True, mode=0o700)
        for name in extras:
            (aside / name).parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            os.replace(target / name, aside / name)
        changed += [f"quarantined:{name}" for name in extras]
    return changed


def canonical_profile(pool, pool_path):
    profile = profile_directory(pool, pool_path)
    return profile if (profile / "settings.json").is_file() else None


def profile_targets(pool, pool_path):
    """Enrolled slots plus prepared, not yet enrolled slot directories."""
    targets, seen = [], set()
    for account in named(pool)["accounts"]:
        if account["configurationDirectory"] is not None:
            targets.append((account["slot"], account["configurationDirectory"]))
    root = Path(pool_path).parent
    for entry in sorted(root.iterdir()):
        config = entry / "config"
        if SLOT.fullmatch(entry.name) and config.is_dir() and not config.is_symlink():
            targets.append((entry.name, str(config)))
    result = []
    for slot, directory in targets:
        resolved = str(Path(directory).resolve())
        if resolved not in seen:
            seen.add(resolved)
            result.append((slot, directory))
    return result


def sync_profile(pool_path, seed=None):
    """Copy one canonical profile into every slot. Reports slot and item names only."""
    pool = load_pool(pool_path)
    profile = profile_directory(pool, pool_path)
    if seed is not None:
        profile.mkdir(parents=True, exist_ok=True, mode=0o700)
        os.chmod(profile, 0o700)
        copy_profile(private_directory(seed), profile)
    if canonical_profile(pool, pool_path) is None:
        raise ValueError("No canonical Claude profile; seed one with --seed")
    slots = []
    for slot, directory in profile_targets(pool, pool_path):
        changed = copy_profile(profile, private_directory(directory))
        slots.append({"slot": slot, "changed": changed, "drift": profile_drift(profile, directory)})
    return {"slots": slots}


def session_plugins(pool_path, directory):
    """The enabledPlugins a session passes so only the canonical plugins load.

    Any plugin a slot names that the canonical profile does not enable is
    switched off explicitly. None when no canonical profile exists.
    """
    pool = load_pool(pool_path)
    profile = canonical_profile(pool, pool_path)
    if profile is None:
        return None
    canonical = json.loads((profile / "settings.json").read_text()).get("enabledPlugins") or {}
    enabled = {name: value is True for name, value in canonical.items()}
    if directory:
        for name, key in (("settings.json", "enabledPlugins"), ("plugins/installed_plugins.json", "plugins")):
            try:
                names = json.loads((Path(directory) / name).read_text()).get(key) or {}
            except (OSError, ValueError, AttributeError):
                continue
            for plugin in names:
                enabled.setdefault(plugin, False)
    return enabled


def main(argv):
    if len(argv) >= 3 and argv[1] in {"report", "prepare-slot", "enroll", "sync-profile", "limit-waste",
                                       "refresh-idle", "release", "breaker-alerts", "breaker-drain", "journal",
                                       "adopt-proxy", "loop-verdict", "remove-copies", "correct"}:
        operation, path = argv[1], argv[2]
        if operation == "journal":
            # Floor moves, reserve changes and limit moves, oldest first.
            after = int(argv[argv.index("--after") + 1]) if "--after" in argv[3:] else 0
            with closing(database(load_pool(path))) as db:
                for entry in journal_entries(db, after=after):
                    print(json.dumps(entry, separators=(",", ":")))
            return
        if operation == "adopt-proxy":
            # Owner migration step: copy one pinned session's history into a seat-proxied body directory.
            import argparse
            parser = argparse.ArgumentParser(prog="account-pool.py adopt-proxy POOL")
            parser.add_argument("--body-config", required=True)
            parser.add_argument("--workspace", required=True)
            parser.add_argument("--native", required=True)
            parsed = parser.parse_args(argv[3:])
            print(json.dumps(adopt_proxy(load_pool(path), body_config=parsed.body_config,
                                         workspace=parsed.workspace, native=parsed.native)))
            return
        if operation == "loop-verdict":
            # The loop guard's verdict on one session: loop-verdict POOL KEY stuck|valid [DECISION].
            print(json.dumps({"key": argv[3], "verdict": loop_verdict(
                load_pool(path), key=argv[3], verdict=argv[4], decision=argv[5] if len(argv) > 5 else None)}))
            return
        if operation == "release":
            # Owner command: end a breaker hold on one session (native UUID or body:session).
            print(json.dumps(release(load_pool(path), argv[3])))
            return
        if operation == "correct":
            # Owner command: take back one wrong notice of paid use (its number is in `report`).
            import argparse
            parser = argparse.ArgumentParser(prog="account-pool.py correct POOL")
            parser.add_argument("notice", type=int)
            parser.add_argument("--by", required=True)
            parser.add_argument("--why", required=True)
            parsed = parser.parse_args(argv[3:])
            print(json.dumps(correct(load_pool(path), parsed.notice, by=parsed.by, why=parsed.why)))
            return
        if operation == "remove-copies":
            result = remove_copies(load_pool(path), dry_run="--dry-run" in argv[3:])
            print(json.dumps(result))
            raise SystemExit(result["stopped"] not in (None, "busy"))
        if operation == "breaker-drain":
            print(json.dumps(breaker_drain(load_pool(path))))
            return
        if operation == "breaker-alerts":
            import argparse
            parser = argparse.ArgumentParser(prog="account-pool.py breaker-alerts POOL")
            parser.add_argument("--after", type=int, default=0)
            parser.add_argument("--producer-id")
            parser.add_argument("--receiving-scope")
            parser.add_argument("--resource-ref")
            parsed = parser.parse_args(argv[3:])
            binding = (parsed.producer_id, parsed.receiving_scope, parsed.resource_ref)
            if any(binding) and not all(binding):
                parser.error("--producer-id, --receiving-scope and --resource-ref go together")
            for record in breaker_alerts(load_pool(path), after=parsed.after, producer_id=parsed.producer_id,
                                         receiving_scope=parsed.receiving_scope, resource_ref=parsed.resource_ref):
                print(json.dumps(record, separators=(",", ":")))
            return
        if operation == "refresh-idle":
            pool = load_pool(path)
            result = refresh_idle(pool)
            # A window reset ends the reserve even when no session sends anything.
            with Transaction(pool) as db:
                result["reserve"] = floor_watch(db, pool, int(time.time()))
            # The same pool-host timer forwards the breaker's alerts, when configured.
            try:
                result["breakerAlerts"] = breaker_drain(pool)
            except (OSError, ValueError, KeyError, ImportError):
                result["breakerAlerts"] = {"state": "unavailable"}
            print(json.dumps(result, indent=1))
            raise SystemExit(1 if any(s["action"] == "still_expiring" for s in result["slots"]) else 0)
        if operation == "limit-waste":
            import argparse
            parser = argparse.ArgumentParser(prog="account-pool.py limit-waste POOL")
            parser.add_argument("--day", type=lambda v: time.strftime("%Y-%m-%d", time.strptime(v, "%Y-%m-%d")))
            parser.add_argument("--threshold", type=float, default=0.05)
            parser.add_argument("--root", action="append", default=[])
            parsed = parser.parse_args(argv[3:])
            day, threshold, roots = parsed.day, parsed.threshold, parsed.root
            print(json.dumps(limit_waste(load_pool(path), day, roots=roots, threshold=threshold), indent=1))
            return
        if operation == "report":
            pool = load_pool(path)
            print(json.dumps(report(pool, verify="--verify" in argv[3:],
                                    profile=canonical_profile(pool, path)), indent=1))
        elif operation == "sync-profile":
            seed = argv[argv.index("--seed") + 1] if "--seed" in argv[3:] else None
            print(json.dumps(sync_profile(path, seed=seed), indent=1))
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
    elif operation == "observe" and "readings" in request:
        print(json.dumps(observe_all(pool, request["readings"])))
    elif operation == "observe":
        record_usage(pool, request.get("native"), request.get("observations"),
                     directory=request.get("configurationDirectory"))
    elif operation == "decide":
        print(json.dumps(decision(pool, **request)))
    elif operation == "record-scope":
        print(json.dumps({"recorded": record_session_scope(pool, **request)}))
    elif operation == "scope-proof":
        print(json.dumps({"proof": scope_proof(pool, request["native"], request["scope"], request["account"])}))
    elif operation == "begin-transfer":
        print(json.dumps({"transfer": begin_transfer(pool, **request)}))
    elif operation == "transfers":
        print(json.dumps(transfer_history(pool, request.get("native"))))
    elif operation == "session":
        print(json.dumps(session_status(pool, request["native"], request.get("email"))))
    elif operation == "select-call":
        selected = select_call(pool, exclude=request.get("exclude", ()))
        named_by = {"account": account_id(selected["email"])} if "email" in selected else {}
        print(json.dumps({**{k: v for k, v in selected.items() if k != "email"}, **named_by}))
    elif operation == "lease":
        print(json.dumps(lease(pool, key=request["key"], exclude=request.get("exclude", ()),
                               skip=request.get("skip", ()), agents=request.get("agents", 0))))
    elif operation == "capacity":
        print(json.dumps(capacity_status(pool, **request)))
    elif operation == "config":
        print(json.dumps(config_status(pool, request["configurationDirectory"], request.get("email"))))
    else:
        raise ValueError("Unknown Claude pool operation")


if __name__ == "__main__":
    main(sys.argv)
