#!/usr/bin/env python3
"""Read a persistent console's running background work from its transcript.

Claude Code records each background launch in the main transcript: an Agent
call with run_in_background returns {"status": "async_launched", "agentId"},
and a Bash call moved to the background returns {"backgroundTaskId"}. The
end of that work arrives later as a <task-notification> naming the task id
and its final status, or as a successful TaskStop/KillShell call. This module
only reads those records; it starts nothing, sends nothing and writes nothing.

Work is reported only while the console's Claude Code process runs the
recorded native session, and only work launched after that process started:
background work does not outlive its process, so work a previous process
launched before a --resume restart is not running. The result is bounded to
MAX_ITEMS items with an overflow count. Descriptions are model-written, so
path-, address- and secret-like tokens are replaced before they are shown;
a description with nothing meaningful left becomes the plain kind label.
"""
import json
import os
import re
import subprocess
import sys
from datetime import datetime
from pathlib import Path

SCHEMA = "dm.claude.background/v1"
MAX_ITEMS = 10
DESCRIPTION_CHARS = 80
# The first reading takes this tail of the transcript; later readings only
# read what was appended since, at most this much per reading.
READ_BYTES = 32 * 1024 * 1024
# Claude Code writes compact JSON; a record without one of these cannot matter.
MARKERS = (b"async_launched", b"backgroundTaskId", b"task-notification", b"TaskStop", b"KillShell",
           b"KillBash", b'"end_turn"', b'"name":"Agent"', b'"name":"Task"', b'"name":"Bash"')
STOP_TOOLS = {"TaskStop": ("task_id", "shell_id"), "KillShell": ("shell_id", "task_id"),
              "KillBash": ("shell_id", "task_id")}
LAUNCH_TOOLS = {"Agent", "Task", "Bash", *STOP_TOOLS}
MAX_CALLS = 4096
NOTICE = re.compile(r"<task-notification>(.*?)</task-notification>", re.S)
NOTICE_ID = re.compile(r"<task-id>\s*([A-Za-z0-9_-]{1,64})\s*</task-id>")
NOTICE_STATUS = re.compile(r"<status>\s*([a-z_]{1,32})\s*</status>")
LIVE_STATUSES = {"running", "pending", "started", "in_progress"}
UUID = re.compile(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}")
# A launch recorded up to this long before the process start time is still its own.
START_SLACK = 2

# Replaced in order, before truncation. Bracketed labels are kept as they are.
REDACTIONS = (
    (re.compile(r"\b[A-Za-z][A-Za-z0-9+.-]*://\S+"), "[link]"),
    (re.compile(r"[\w.+-]+@[\w-]+(?:\.[\w-]+)+"), "[address]"),
    (re.compile(r"(?<![\w\]])(?:~|\.{1,2})?/[^\s,;:]*[^\s,;:.)]"), "[path]"),
    (re.compile(r"(?<![\w\]])~(?![\w])"), "[path]"),
    (re.compile(r"\b\d{1,3}(?:\.\d{1,3}){3}(?::\d+)?\b"), "[address]"),
    (re.compile(r"(?<![\w:])(?:[0-9A-Fa-f]{0,4}:){2,7}[0-9A-Fa-f]{0,4}(?![\w:])"), "[address]"),
    (re.compile(r"\b[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+){2,}\b"), "[address]"),
    (re.compile(r"\b[A-Za-z0-9-]+\.(?:com|net|org|io|dev|ai|ar|app|cloud|local|lan|internal|home|arpa)\b",
                re.I), "[address]"),
    (re.compile(r"\b[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\b", re.I), "[id]"),
    (re.compile(r"\b[0-9A-Fa-f]{12,}\b"), "[id]"),
    (re.compile(r"\b\d{7,}\b"), "[id]"),
    (re.compile(r"[A-Za-z0-9_+=/-]{20,}"), "[id]"),
)
MEANINGFUL = re.compile(r"(?<!\[)\b[^\W\d_]{3,}\b(?!\])")


def redact(text):
    for pattern, label in REDACTIONS:
        text = pattern.sub(label, text)
    return text


def description(value, fallback):
    text = " ".join("".join(c if c.isprintable() else " " for c in str(value or "")).split())
    text = redact(text)
    if not MEANINGFUL.search(re.sub(r"\[(?:link|address|path|id)\]", " ", text)):
        return fallback
    return text if len(text) <= DESCRIPTION_CHARS else text[:DESCRIPTION_CHARS - 1].rstrip() + "…"


def seconds(value):
    if not isinstance(value, str):
        return None
    try:
        return int(datetime.fromisoformat(value.replace("Z", "+00:00")).timestamp())
    except ValueError:
        return None


def texts(content):
    if isinstance(content, str):
        yield content
    elif isinstance(content, list):
        for item in content:
            if isinstance(item, dict):
                if isinstance(item.get("text"), str):
                    yield item["text"]
                if isinstance(item.get("content"), (str, list)):
                    yield from texts(item["content"])


class Tracker:
    """Launches and ends of background work, fed transcript rows in order."""

    def __init__(self):
        self.calls, self.running, self.last_reply = {}, {}, None

    def feed(self, rows):
        for row in rows:
            self.row(row)

    def row(self, row):
        if not isinstance(row, dict) or row.get("isSidechain"):
            return
        message = row.get("message") if isinstance(row.get("message"), dict) else {}
        content = message.get("content")
        at = seconds(row.get("timestamp"))
        if row.get("type") == "assistant" and message.get("stop_reason") == "end_turn" and at is not None:
            self.last_reply = at
        for item in content if isinstance(content, list) else []:
            if not isinstance(item, dict):
                continue
            if item.get("type") == "tool_use" and isinstance(item.get("id"), str):
                if item.get("name") in LAUNCH_TOOLS:
                    self.calls[item["id"]] = item
                    while len(self.calls) > MAX_CALLS:
                        self.calls.pop(next(iter(self.calls)))
            elif item.get("type") == "tool_result" and isinstance(item.get("tool_use_id"), str):
                call = self.calls.pop(item["tool_use_id"], None) or {}
                arguments = call.get("input") if isinstance(call.get("input"), dict) else {}
                result = row.get("toolUseResult") if isinstance(row.get("toolUseResult"), dict) else {}
                if item.get("is_error"):
                    continue
                if result.get("status") == "async_launched" and isinstance(result.get("agentId"), str):
                    self.running[result["agentId"]] = {
                        "kind": "agent", "startedAt": at,
                        "description": description(result.get("description") or arguments.get("description"),
                                                   "agent")}
                elif isinstance(result.get("backgroundTaskId"), str):
                    self.running[result["backgroundTaskId"]] = {
                        "kind": "shell", "startedAt": at,
                        "description": description(arguments.get("description"), "command")}
                elif call.get("name") in STOP_TOOLS:
                    for name in STOP_TOOLS[call["name"]]:
                        self.running.pop(arguments.get(name), None)
        if row.get("type") in ("user", "queue-operation", "attachment"):
            sources = [*texts(content), *([row["content"]] if isinstance(row.get("content"), str) else [])]
            for text in sources:
                for notice in NOTICE.findall(text):
                    task, status = NOTICE_ID.search(notice), NOTICE_STATUS.search(notice)
                    if task and status and status.group(1) not in LIVE_STATUSES:
                        self.running.pop(task.group(1), None)

    def items(self, since=None):
        """Running work, oldest first; with since, only work launched after it."""
        items = [dict(item) for item in self.running.values()
                 if since is None or (item["startedAt"] is not None and item["startedAt"] >= since - START_SLACK)]
        return sorted(items, key=lambda item: (item["startedAt"] is None, item["startedAt"] or 0))


def background_items(rows):
    """Running background work recorded in these rows and the last finished reply time."""
    tracker = Tracker()
    tracker.feed(rows)
    return tracker.items(), tracker.last_reply


def parse(raw, stops=None):
    """Rows that can matter. A stop call's result row carries no marker (its
    toolUseResult is {"message", "task_id", "task_type", "command"}), so the
    ids of stop calls already seen are kept in stops, across readings when
    the caller keeps the set, and the row naming one of them is read too."""
    stops = set() if stops is None else stops
    rows = []
    for line in raw.split(b"\n"):
        if not (any(marker in line for marker in MARKERS) or any(stop in line for stop in stops)):
            continue
        try:
            row = json.loads(line)
        except ValueError:
            continue
        rows.append(row)
        content = row.get("message", {}).get("content") if isinstance(row, dict) and isinstance(
            row.get("message"), dict) else None
        for item in content if isinstance(content, list) else []:
            if not isinstance(item, dict):
                continue
            if item.get("type") == "tool_use" and item.get("name") in STOP_TOOLS and isinstance(item.get("id"), str):
                stops.add(json.dumps(item["id"]).encode())
                while len(stops) > MAX_CALLS:
                    stops.pop()
            elif item.get("type") == "tool_result" and isinstance(item.get("tool_use_id"), str):
                stops.discard(json.dumps(item["tool_use_id"]).encode())
    return rows


class Reader:
    """Incremental reading of one transcript: each reading parses only the
    complete lines appended since the previous one."""

    def __init__(self, path):
        self.path, self.identity, self.offset, self.tracker = str(path), None, 0, Tracker()
        self.stops = set()

    def refresh(self):
        with open(self.path, "rb", opener=lambda p, f: os.open(p, f | os.O_NOFOLLOW)) as stream:
            seen = os.fstat(stream.fileno())
            identity = (seen.st_dev, seen.st_ino)
            if identity != self.identity or seen.st_size < self.offset:
                # Another or a rewritten file: start again from its tail.
                self.identity, self.tracker, self.stops = identity, Tracker(), set()
                self.offset = max(0, seen.st_size - READ_BYTES)
                if self.offset:
                    stream.seek(self.offset - 1)
                    if stream.read(1) != b"\n":
                        partial = stream.readline()  # Skip a partial first line.
                        self.offset += len(partial)
            stream.seek(self.offset)
            raw = stream.read(min(READ_BYTES, seen.st_size - self.offset))
        end = raw.rfind(b"\n") + 1
        if end:
            self.tracker.feed(parse(raw[:end], self.stops))
            self.offset += end
        return self.tracker


def _proc_start(pid):
    """Process start time, in Unix seconds."""
    raw = Path(f"/proc/{pid}/stat").read_text()
    ticks = int(raw[raw.rindex(")") + 2:].split()[19])
    boot = next(int(line.split()[1]) for line in Path("/proc/stat").read_text().splitlines()
                if line.startswith("btime "))
    return boot + ticks / os.sysconf("SC_CLK_TCK")


def console_process(topic, native):
    """Start time of the topic console's Claude Code process when it runs this
    native session, read from its tmux pane; None when it does not."""
    socket = Path(f"/tmp/tmux-{os.getuid()}") / f"dm-claude-console-{topic}"
    try:
        if socket.lstat().st_uid != os.getuid():
            return None
        pane = subprocess.run(["/usr/bin/tmux", "-N", "-S", str(socket), "display-message", "-p", "-t", "main",
                               "#{pane_pid}"], capture_output=True, text=True, timeout=5)
    except (OSError, subprocess.SubprocessError):
        return None
    shell = pane.stdout.strip()
    if pane.returncode != 0 or not shell.isdecimal():
        return None
    for entry in [shell, *(e for e in os.listdir("/proc") if e.isdecimal())]:
        try:
            if entry != shell and int(Path(f"/proc/{entry}/stat").read_text().rsplit(")", 1)[1].split()[1]) != int(shell):
                continue
            argv = Path(f"/proc/{entry}/cmdline").read_bytes().split(b"\0")
            if any(argv[i] in (b"--resume", b"--session-id") and argv[i + 1] == native.encode()
                   for i in range(len(argv) - 1)):
                return _proc_start(int(entry))
        except (OSError, ValueError, IndexError):
            continue
    return None


def observe(state, process=console_process, cache=None):
    """Bounded running background work of the console kept in this state directory.

    A long-lived reader passes a dict as cache: each later reading then only
    reads what the transcript appended."""
    state = Path(state)
    empty = {"schema": SCHEMA, "resident": False, "items": [], "overflow": 0}
    try:
        native = (state / "native-session").read_text().strip()
        transcript = Path((state / "transcript-path").read_text().strip())
    except OSError:
        return empty
    if not UUID.fullmatch(native) or transcript.name != native + ".jsonl" or not transcript.is_absolute():
        return empty
    started = process(state.name, native)
    if started is None:
        return empty
    cache = {} if cache is None else cache
    reader = cache.get(str(state))
    if reader is None or reader.path != str(transcript):
        reader = cache[str(state)] = Reader(transcript)
    try:
        tracker = reader.refresh()
    except OSError:
        cache.pop(str(state), None)
        return empty
    items = tracker.items(since=started)
    result = {"schema": SCHEMA, "resident": True, "sessionId": native,
              "items": items[:MAX_ITEMS], "overflow": max(0, len(items) - MAX_ITEMS)}
    if tracker.last_reply is not None:
        result["lastReplyAt"] = tracker.last_reply
    return result


if __name__ == "__main__":
    try:
        if len(sys.argv) != 2 or not re.fullmatch(r"[A-Za-z0-9_-]{1,64}", Path(sys.argv[1]).name):
            raise ValueError("Select one console state directory")
        print(json.dumps(observe(sys.argv[1])))
    except (OSError, ValueError):
        sys.exit(1)
