#!/usr/bin/env python3
"""Forward a persistent console's replies made outside Gateway turns.

Runs beside the console (same systemd unit). While a Gateway turn is active
(`turn-active` exists) the worker owns delivery; otherwise each finished
assistant reply (end_turn, main thread) is posted to the topic through
Gateway's owner control, with the message uuid as dedup source.

Delivery accounting: the cursor advances past a reply only after Gateway
accepted every part of it. A refused or unreachable post keeps the reply
pending (also if a Gateway turn starts meanwhile) and is retried with a
bounded backoff; Gateway deduplicates by source, so a retry after a lost
acknowledgement cannot publish twice. A reply longer than one console output
is sent whole, as ordered parts with their own derived sources.

With the account pool file as a sixth argument it also records every typed
provider refusal in the transcript for the slot the console runs on, also
while no Gateway turn is collecting (a native goal or a queued reply that
continues after a turn closed).
"""
import base64
import importlib.util
import json
import os
import subprocess
import sys
import time
import uuid
from pathlib import Path

# Gateway's owner control accepts at most this many characters per output.
PART_CHARS = 4000
FIRST_RETRY_SECONDS = 2
MAX_RETRY_SECONDS = 60


def transcript(state):
    try:
        return Path((state / "transcript-path").read_text().strip())
    except FileNotFoundError:
        return None


def load_state(cursor_file, path):
    """The cursor belongs to one transcript; another transcript starts at its end."""
    try:
        saved = json.loads(cursor_file.read_text())
        if isinstance(saved, dict) and saved.get("path") == str(path):
            offset = int(saved["offset"])
            pending = saved.get("pending")
            return {"path": str(path), "offset": offset,
                    "scanned": max(offset, int(saved.get("scanned", offset))),
                    "pending": pending if isinstance(pending, str) else None,
                    "done": int(saved.get("done", 0)) if isinstance(pending, str) else 0}
    except (FileNotFoundError, ValueError, KeyError, TypeError):
        pass
    end = path.stat().st_size if path and path.exists() else 0
    return {"path": str(path), "offset": end, "scanned": end, "pending": None, "done": 0}


def load_cursor(cursor_file, path):
    return load_state(cursor_file, path)["offset"]


def save_state(cursor_file, cursor):
    temporary = cursor_file.with_name(cursor_file.name + ".tmp")
    temporary.write_text(json.dumps(cursor))
    os.replace(temporary, cursor_file)


def load_pooler():
    spec = importlib.util.spec_from_file_location("claude_account_pool", Path(__file__).with_name("account-pool.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def record_limits(pool_file, path, rows, pooler=None):
    """Record typed refusals of these rows for the slot owning this transcript; never raises."""
    if not pool_file:
        return 0
    recorded = 0
    try:
        pooler = pooler or load_pooler()
        pool = pooler.load_pool(pool_file)
        # <config>/projects/<workspace>/<native>.jsonl: the slot's configuration directory.
        directory = str(Path(path).parent.parent.parent)
        for row in rows:
            if pooler.transcript_limit(row) is not None:
                recorded += bool(pooler.record_transcript_limit(pool, row, directory=directory))
    except Exception:  # noqa: BLE001 - accounting never stops forwarding
        pass
    return recorded


def reply_text(row):
    """The visible text of a finished main-thread reply, or None."""
    if not isinstance(row, dict):
        return None
    message = row.get("message") or {}
    if row.get("type") != "assistant" or row.get("isSidechain") or message.get("stop_reason") != "end_turn":
        return None
    text = "".join(item.get("text", "") for item in message.get("content", [])
                   if isinstance(item, dict) and item.get("type") == "text").strip()
    return text if text and row.get("uuid") else None


def recent_rows(path, limit=1024 * 1024):
    """The transcript's last rows, for the own-goal confirmation."""
    try:
        with open(path, "rb") as stream:
            stream.seek(0, os.SEEK_END)
            stream.seek(max(0, stream.tell() - limit))
            raw = stream.read()
    except OSError:
        return []
    rows = []
    for line in raw.splitlines():
        try:
            rows.append(json.loads(line))
        except ValueError:
            pass
    return rows


def split_reply(text, limit=PART_CHARS):
    """Ordered parts within the control bound, cut at a line or word when possible."""
    parts = []
    rest = text
    while len(rest) > limit:
        window = rest[:limit]
        cut = window.rfind("\n")
        if cut < limit // 2:
            cut = window.rfind(" ")
        if cut < limit // 2:
            cut = limit
        head, rest = rest[:cut].rstrip(), rest[cut:].lstrip()
        if head:
            parts.append(head)
    if rest.strip():
        parts.append(rest)
    return parts


def part_sources(source, count):
    """Part 0 keeps the native message uuid; later parts get stable derived uuids."""
    try:
        namespace = uuid.UUID(source)
    except ValueError:
        namespace = uuid.uuid5(uuid.NAMESPACE_URL, source)
    return [source] + [str(uuid.uuid5(namespace, f"part-{index}")) for index in range(1, count)]


def post(gateway, config, chat, thread, source, text):
    """True only when Gateway's owner control accepted the output."""
    body = base64.b64encode(text.encode()).decode()
    try:
        result = subprocess.run([gateway, "--control", config, "topics", "console-output",
                                 chat, thread, source, body], capture_output=True, timeout=30)
    except (OSError, subprocess.SubprocessError):
        return False
    return result.returncode == 0


def step(state, chat, thread, gateway, config, pool_file, cursor, path, send=post):
    """One pass over new transcript rows. Returns True when nothing is left pending."""
    cursor_file = state / "forwarder-cursor"
    try:
        floor = int((state / "forward-from").read_text())
    except (FileNotFoundError, ValueError):
        floor = 0
    size = path.stat().st_size
    # The cursor reads every row once for refusals; the forward floor only
    # skips delivery of replies a Gateway turn already collected.
    cursor["offset"] = min(cursor["offset"], size)
    with open(path, "rb") as stream:
        stream.seek(cursor["offset"])
        raw = stream.read(8 * 1024 * 1024)
    end = raw.rfind(b"\n") + 1
    if not end:
        return cursor["pending"] is None
    lines = raw[:end].splitlines(keepends=True)
    rows = []
    for line in lines:
        try:
            rows.append(json.loads(line))
        except ValueError:
            rows.append(None)
    position = cursor["offset"]
    fresh = []
    for line, row in zip(lines, rows):
        if position >= cursor["scanned"] and row is not None:
            fresh.append(row)
        position += len(line)
    record_limits(pool_file, path, fresh)
    cursor["scanned"] = max(cursor["scanned"], cursor["offset"] + end)
    active = (state / "turn-active").exists()
    position = cursor["offset"]
    for line, row in zip(lines, rows):
        start, position = position, position + len(line)
        text = reply_text(row) if start >= floor else None
        if text is None and start >= floor and not active:
            # A goal continuation the human-waiting guard ended outside a Gateway turn.
            text = guard_notice(row)
        if text and (not active or cursor["pending"] == row["uuid"]):
            parts = split_reply(text)
            sources = part_sources(row["uuid"], len(parts))
            done = cursor["done"] if cursor["pending"] == row["uuid"] else 0
            for index in range(done, len(parts)):
                if not send(gateway, config, chat, thread, sources[index], parts[index]):
                    # Keep this reply and everything after it for the next pass.
                    cursor.update(offset=start, pending=row["uuid"], done=index)
                    save_state(cursor_file, cursor)
                    return False
        cursor.update(offset=position, pending=None, done=0)
    save_state(cursor_file, cursor)
    return True


OWN_GOAL = "own-goal.json"
GUARD_PREFIX = "[human-waiting guard]"
WORKING_MARKERS = ("esc to interrupt", "esc to cancel")
GOAL_TYPE_RETRY_SECONDS = 20


def guard_notice(row):
    """A short topic line for a native goal continuation the guard ended."""
    if not (isinstance(row, dict) and row.get("type") == "system"
            and row.get("subtype") == "stop_hook_summary" and not row.get("isSidechain")
            and row.get("preventedContinuation") is True and row.get("uuid")):
        return None
    reason = row.get("stopReason")
    if not (isinstance(reason, str) and reason.startswith(GUARD_PREFIX)):
        return None
    return "Goal continuation held. " + reason[len(GUARD_PREFIX):].strip()


class Tmux:
    """The console's own tmux server (same naming as the console worker)."""

    def __init__(self, state):
        self.socket = Path(f"/tmp/tmux-{os.getuid()}") / f"dm-claude-console-{Path(state).name}"

    def run(self, *args):
        return subprocess.run(["/usr/bin/tmux", "-N", "-S", str(self.socket), *args],
                              capture_output=True, text=True, timeout=10)

    def screen(self):
        out = self.run("capture-pane", "-p", "-t", "main")
        return out.stdout if out.returncode == 0 else None

    def type(self, text):
        for start in range(0, len(text), 40):
            self.run("send-keys", "-l", "-t", "main", "--", text[start:start + 40])
            time.sleep(.07)
        self.run("send-keys", "-t", "main", "Enter")


def idle_with_empty_composer(screen):
    """Claude is not working and its composer holds no draft."""
    if not screen or any(marker in screen.lower() for marker in WORKING_MARKERS):
        return False
    if "❯" not in screen:
        return False
    draft = screen.rsplit("❯", 1)[-1].split("\n", 1)[0]
    return not draft.strip()


def goal_command(hold):
    if hold.get("action") in ("clear", "complete"):
        return "/goal clear"
    condition = hold.get("newCondition")
    if hold.get("action") == "set" and isinstance(condition, str) and condition.strip():
        return "/goal " + " ".join(part.strip() for part in condition.splitlines() if part.strip())
    return None


def goal_applied(hold, rows):
    """Whether the native goal_status sentinel confirms the typed command."""
    for row in rows:
        status = row.get("attachment") if isinstance(row, dict) else None
        if (row.get("type") != "attachment" or row.get("isSidechain") or not isinstance(status, dict)
                or status.get("type") != "goal_status" or status.get("sentinel") is not True):
            continue
        if hold["action"] in ("clear", "complete") and status.get("met") is True:
            return True
        if (hold["action"] == "set" and status.get("met") is False
                and status.get("condition") == goal_command(hold)[len("/goal "):]):
            return True
    return False


def announce_text(hold):
    action = hold.get("action")
    return {"pause": "Paused its own goal; continuations are held.",
            "resume": "Resumed its own goal.",
            "clear": "Cleared its own goal.",
            "complete": "Marked its own goal complete and cleared it.",
            "set": f"Set its own goal: {hold.get('newCondition', '')}"[:PART_CHARS]}.get(action)


def own_goal_step(state, rows, chat, thread, gateway, config, send=post, console=None, lock=None):
    """Announce the session's own goal change and apply clear or set natively.

    Typing happens only outside Gateway turns, with the console idle, its
    composer empty and the writer lease free (never waited for), and is
    confirmed by the native goal sentinel. Gateway applies and announces a
    change that a Gateway turn also took (via "gateway")."""
    path = Path(state) / OWN_GOAL
    try:
        hold = json.loads(path.read_text())
    except (OSError, ValueError):
        return
    if not isinstance(hold, dict) or not isinstance(hold.get("operation"), str):
        return
    changed = False
    if hold.get("via") != "gateway" and not hold.get("announced"):
        text = announce_text(hold)
        source = str(uuid.uuid5(uuid.NAMESPACE_URL, "own-goal/" + hold["operation"]))
        if text and send(gateway, config, chat, thread, source, text):
            hold["announced"] = changed = True
    if hold.get("action") == "resume" and (hold.get("announced") or hold.get("via") == "gateway"):
        path.unlink(missing_ok=True)
        return
    command = goal_command(hold) if hold.get("via") != "gateway" else None
    if command and hold.get("typedAt") and goal_applied(hold, rows):
        path.unlink(missing_ok=True)
        return
    due = not hold.get("typedAt") or time.time() - hold["typedAt"] >= GOAL_TYPE_RETRY_SECONDS
    if command and due and not (Path(state) / "turn-active").exists():
        console = console or Tmux(state)
        if idle_with_empty_composer(console.screen()):
            with (lock or writer_lease)(state) as held:
                if held:
                    console.type(command)
                    hold["typedAt"] = int(time.time())
                    changed = True
    if changed:
        temporary = path.with_name(path.name + ".tmp")
        temporary.write_text(json.dumps(hold))
        os.replace(temporary, path)


class writer_lease:
    """The console's writer lease, taken only when free (never waited for)."""

    def __init__(self, state):
        self.path = Path(state) / "writer.lock"
        self.fd = None

    def __enter__(self):
        import fcntl
        try:
            self.fd = os.open(self.path, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
            fcntl.flock(self.fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return True
        except OSError:
            return False

    def __exit__(self, *exc):
        if self.fd is not None:
            os.close(self.fd)
        return False


def main(state, chat, thread, gateway, config, pool_file=None):
    cursor_file = state / "forwarder-cursor"
    path = transcript(state)
    cursor = load_state(cursor_file, path)
    current = path
    delay = FIRST_RETRY_SECONDS
    while True:
        time.sleep(delay)
        path = transcript(state)
        if path != current:
            current, cursor = path, load_state(cursor_file, path)
        if not path or not path.exists():
            continue
        delivered = step(state, chat, thread, gateway, config, pool_file, cursor, path)
        try:
            own_goal_step(state, recent_rows(path), chat, thread, gateway, config)
        except Exception:  # noqa: BLE001 - the own-goal step never stops forwarding
            pass
        delay = FIRST_RETRY_SECONDS if delivered else min(delay * 2, MAX_RETRY_SECONDS)


if __name__ == "__main__":
    main(Path(sys.argv[1]), *sys.argv[2:6], *(sys.argv[6:7] or [None]))
