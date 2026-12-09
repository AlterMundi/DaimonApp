#!/usr/bin/env python3
"""Read a persistent console's running background work from its transcript.

Claude Code records each background launch in the main transcript: an Agent
call with run_in_background returns {"status": "async_launched", "agentId"},
and a Bash call moved to the background returns {"backgroundTaskId"}. The
end of that work arrives later as a <task-notification> naming the task id
and its final status, or as a successful TaskStop/KillShell call. This module
only reads those records; it starts nothing, sends nothing and writes nothing.

Work is reported only while the console that owns the transcript is resident
(its tmux server answers and it still runs the recorded native session):
background work does not outlive its Claude Code process, so a stopped
console has none. The result is bounded to MAX_ITEMS items with an overflow
count; descriptions are short single lines.
"""
import json
import os
import re
import socket
import sys
import time
from datetime import datetime
from pathlib import Path

SCHEMA = "dm.claude.background/v1"
MAX_ITEMS = 10
DESCRIPTION_CHARS = 80
# The tail of the transcript read for launches and ends.
READ_BYTES = 32 * 1024 * 1024
# Claude Code writes compact JSON; a record without one of these cannot matter.
MARKERS = (b"async_launched", b"backgroundTaskId", b"task-notification", b"TaskStop", b"KillShell",
           b"KillBash", b'"end_turn"', b'"name":"Agent"', b'"name":"Task"', b'"name":"Bash"')
STOP_TOOLS = {"TaskStop": ("task_id", "shell_id"), "KillShell": ("shell_id", "task_id"),
              "KillBash": ("shell_id", "task_id")}
NOTICE = re.compile(r"<task-notification>(.*?)</task-notification>", re.S)
NOTICE_ID = re.compile(r"<task-id>\s*([A-Za-z0-9_-]{1,64})\s*</task-id>")
NOTICE_STATUS = re.compile(r"<status>\s*([a-z_]{1,32})\s*</status>")
LIVE_STATUSES = {"running", "pending", "started", "in_progress"}
UUID = re.compile(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}")


def description(value, fallback):
    text = " ".join("".join(c if c.isprintable() else " " for c in str(value or "")).split())
    if not text:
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


def background_items(rows):
    """Running background work recorded in these transcript rows, oldest first.

    Also returns the time of the last finished main-thread reply, so a
    projection can tell a quiet console from one that just answered."""
    calls, running, last_reply = {}, {}, None
    for row in rows:
        if not isinstance(row, dict) or row.get("isSidechain"):
            continue
        message = row.get("message") if isinstance(row.get("message"), dict) else {}
        content = message.get("content")
        at = seconds(row.get("timestamp"))
        if row.get("type") == "assistant" and message.get("stop_reason") == "end_turn" and at is not None:
            last_reply = at
        for item in content if isinstance(content, list) else []:
            if not isinstance(item, dict):
                continue
            if item.get("type") == "tool_use" and isinstance(item.get("id"), str):
                calls[item["id"]] = item
            elif item.get("type") == "tool_result" and isinstance(item.get("tool_use_id"), str):
                call = calls.get(item["tool_use_id"]) or {}
                arguments = call.get("input") if isinstance(call.get("input"), dict) else {}
                result = row.get("toolUseResult") if isinstance(row.get("toolUseResult"), dict) else {}
                if item.get("is_error"):
                    continue
                if result.get("status") == "async_launched" and isinstance(result.get("agentId"), str):
                    running[result["agentId"]] = {
                        "kind": "agent", "startedAt": at,
                        "description": description(result.get("description") or arguments.get("description"),
                                                   "agent")}
                elif isinstance(result.get("backgroundTaskId"), str):
                    running[result["backgroundTaskId"]] = {
                        "kind": "shell", "startedAt": at,
                        "description": description(arguments.get("description"), "command")}
                elif call.get("name") in STOP_TOOLS:
                    for name in STOP_TOOLS[call["name"]]:
                        running.pop(arguments.get(name), None)
        if row.get("type") in ("user", "queue-operation", "attachment"):
            sources = [*texts(content), *([row["content"]] if isinstance(row.get("content"), str) else [])]
            for text in sources:
                for notice in NOTICE.findall(text):
                    task, status = NOTICE_ID.search(notice), NOTICE_STATUS.search(notice)
                    if task and status and status.group(1) not in LIVE_STATUSES:
                        running.pop(task.group(1), None)
    items = sorted(running.values(), key=lambda item: (item["startedAt"] is None, item["startedAt"] or 0))
    return items, last_reply


def read_rows(path):
    """The transcript tail's records that can launch, end or answer work."""
    with open(path, "rb", opener=lambda p, f: os.open(p, f | os.O_NOFOLLOW)) as stream:
        size = os.fstat(stream.fileno()).st_size
        start = max(0, size - READ_BYTES)
        stream.seek(start)
        raw = stream.read(READ_BYTES)
    lines = raw.split(b"\n")
    if start:
        lines = lines[1:]  # A partial first line.
    rows = []
    for line in lines:
        if any(marker in line for marker in MARKERS):
            try:
                rows.append(json.loads(line))
            except ValueError:
                continue
    return rows


def console_alive(topic):
    """True when the topic console's tmux server answers on its own socket."""
    path = Path(f"/tmp/tmux-{os.getuid()}") / f"dm-claude-console-{topic}"
    try:
        if path.lstat().st_uid != os.getuid():
            return False
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as probe:
            probe.settimeout(1)
            probe.connect(str(path))
        return True
    except OSError:
        return False


def observe(state, alive=console_alive, cache=None):
    """Bounded running background work of the console kept in this state directory.

    A long-lived reader may pass a dict as cache: an unchanged transcript is
    then not read again."""
    state = Path(state)
    empty = {"schema": SCHEMA, "resident": False, "items": [], "overflow": 0}
    try:
        native = (state / "native-session").read_text().strip()
        transcript = Path((state / "transcript-path").read_text().strip())
    except OSError:
        return empty
    if not UUID.fullmatch(native) or transcript.name != native + ".jsonl" or not transcript.is_absolute():
        return empty
    if not alive(state.name):
        return empty
    try:
        seen = transcript.stat()
        version = (str(transcript), seen.st_size, seen.st_mtime_ns)
        cached = (cache or {}).get(str(state))
        if cached and cached[0] == version:
            items, last_reply = cached[1]
        else:
            items, last_reply = background_items(read_rows(transcript))
            if cache is not None:
                cache[str(state)] = (version, (items, last_reply))
    except OSError:
        return empty
    result = {"schema": SCHEMA, "resident": True, "sessionId": native,
              "items": items[:MAX_ITEMS], "overflow": max(0, len(items) - MAX_ITEMS)}
    if last_reply is not None:
        result["lastReplyAt"] = last_reply
    return result


if __name__ == "__main__":
    try:
        if len(sys.argv) != 2 or not re.fullmatch(r"[A-Za-z0-9_-]{1,64}", Path(sys.argv[1]).name):
            raise ValueError("Select one console state directory")
        print(json.dumps(observe(sys.argv[1])))
    except (OSError, ValueError):
        sys.exit(1)
