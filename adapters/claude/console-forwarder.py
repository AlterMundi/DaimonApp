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

Repetition breaker: Gateway withholds a reply that repeats the session's
previous ones (a native goal re-waking a blocked session over and over).
Such a reply counts as handled, so the cursor moves past it, and when Gateway
asks for it this forwarder stops the loop at its source: the native interrupt
key, then `/goal clear` typed into this console, and a receipt back to
Gateway (`topics console-stop`). Gateway keeps withholding duplicates even
when that stop fails.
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
# A loop that keeps going after a console stop is stopped again, at most this often.
RESTOP_SECONDS = 30
WORKING_MARKERS = ("esc to interrupt", "esc to cancel")
GOAL_CLEAR_COMMAND = "/goal clear"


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
    """Gateway's control result when it accepted the output, else None."""
    body = base64.b64encode(text.encode()).decode()
    try:
        result = subprocess.run([gateway, "--control", config, "topics", "console-output",
                                 chat, thread, source, body], capture_output=True, timeout=30)
    except (OSError, subprocess.SubprocessError):
        return None
    if result.returncode != 0:
        return None
    try:
        reply = json.loads(result.stdout or b"{}")
    except ValueError:
        return {}
    selected = reply.get("result") if isinstance(reply, dict) else None
    return selected if isinstance(selected, dict) else {}


def withheld(result):
    """The repetition incident when Gateway withheld this reply as a repeat."""
    if isinstance(result, dict) and result.get("suppressed") == "repetition":
        return str(result.get("incident") or "")
    return None


def tmux(state, *args, run=subprocess.run):
    socket = Path(f"/tmp/tmux-{os.getuid()}") / f"dm-claude-console-{state.name}"
    return run(["/usr/bin/tmux", "-N", "-S", str(socket), *args],
               capture_output=True, text=True, timeout=10)


def stop_console(state, run=subprocess.run, sleep=time.sleep):
    """Interrupt this console's native turn and clear its native goal.

    Returns a plain outcome code. A Gateway turn owns its console: while one
    is active Gateway's own interruption applies and nothing is typed here.
    """
    if (state / "turn-active").exists():
        return "gateway_turn_active"
    try:
        if tmux(state, "has-session", "-t", "main", run=run).returncode != 0:
            return "console_unavailable"
        # The native interrupt key stops the running goal iteration.
        if tmux(state, "send-keys", "-t", "main", "Escape", run=run).returncode != 0:
            return "interrupt_failed"
        sleep(1.5)
        typed = tmux(state, "send-keys", "-l", "-t", "main", "--", GOAL_CLEAR_COMMAND, run=run)
        entered = tmux(state, "send-keys", "-t", "main", "Enter", run=run)
        if typed.returncode != 0 or entered.returncode != 0:
            return "goal_clear_failed"
        sleep(3)
        screen = tmux(state, "capture-pane", "-p", "-t", "main", run=run)
        if screen.returncode != 0:
            return "unconfirmed"
        return "still_working" if any(m in screen.stdout.lower() for m in WORKING_MARKERS) else "stopped"
    except (OSError, subprocess.SubprocessError):
        return "tmux_unavailable"


def report_stop(gateway, config, chat, thread, incident, outcome):
    try:
        subprocess.run([gateway, "--control", config, "topics", "console-stop",
                        chat, thread, incident, outcome], capture_output=True, timeout=30)
    except (OSError, subprocess.SubprocessError):
        pass


def answer_repetition(state, chat, thread, gateway, config, incident, stop=stop_console,
                      report=report_stop, now=time.time):
    """Stop the console once per incident, again only if the loop persists."""
    marker = state / "repetition-stop"
    try:
        last = json.loads(marker.read_text())
    except (FileNotFoundError, ValueError):
        last = {}
    if last.get("incident") == incident and now() - float(last.get("at", 0)) < RESTOP_SECONDS:
        return None
    outcome = stop(state)
    save_state(marker, {"incident": incident, "at": now(), "outcome": outcome})
    if incident:
        report(gateway, config, chat, thread, incident, outcome)
    return outcome


def step(state, chat, thread, gateway, config, pool_file, cursor, path, send=post,
         on_repetition=answer_repetition):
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
        if text and (not active or cursor["pending"] == row["uuid"]):
            parts = split_reply(text)
            sources = part_sources(row["uuid"], len(parts))
            done = cursor["done"] if cursor["pending"] == row["uuid"] else 0
            for index in range(done, len(parts)):
                result = send(gateway, config, chat, thread, sources[index], parts[index])
                if result is None or result is False:
                    # Keep this reply and everything after it for the next pass.
                    cursor.update(offset=start, pending=row["uuid"], done=index)
                    save_state(cursor_file, cursor)
                    return False
                incident = withheld(result)
                if incident is not None:
                    # A repeat: handled without publication, rest of it too.
                    cursor.update(offset=position, pending=None, done=0)
                    save_state(cursor_file, cursor)
                    if result.get("stop_console"):
                        on_repetition(state, chat, thread, gateway, config, incident)
                    break
        cursor.update(offset=position, pending=None, done=0)
    save_state(cursor_file, cursor)
    return True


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
        delay = FIRST_RETRY_SECONDS if delivered else min(delay * 2, MAX_RETRY_SECONDS)


if __name__ == "__main__":
    main(Path(sys.argv[1]), *sys.argv[2:6], *(sys.argv[6:7] or [None]))
