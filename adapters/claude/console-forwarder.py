#!/usr/bin/env python3
"""Forward a persistent console's replies made outside Gateway turns.

Runs beside the console (same systemd unit). While a Gateway turn is active
(`turn-active` exists) the worker owns delivery; otherwise each finished
assistant reply (end_turn, main thread) is posted to the topic through
Gateway's owner control, with the message uuid as dedup source.

A native goal keeps its Gateway turn open until the goal ends (`turn-goal`
marks it). Its finished replies, including answers to the human's corrections,
are posted as they happen instead of waiting for the goal to end.
"""
import base64
import json
import subprocess
import sys
import time
from pathlib import Path

state, chat, thread, gateway, config = Path(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5]
cursor_file = state / "forwarder-cursor"


def transcript():
    try:
        return Path((state / "transcript-path").read_text().strip())
    except FileNotFoundError:
        return None


def load_cursor(path):
    """The cursor belongs to one transcript; another transcript starts at its end."""
    try:
        saved = json.loads(cursor_file.read_text())
        if isinstance(saved, dict) and saved.get("path") == str(path):
            return int(saved["offset"])
    except (FileNotFoundError, ValueError, KeyError, TypeError):
        pass
    return path.stat().st_size if path and path.exists() else 0


def main():
    path = transcript()
    offset = load_cursor(path)
    current = path
    while True:
        time.sleep(2)
        path = transcript()
        if path != current:
            current, offset = path, load_cursor(path)
        if not path or not path.exists():
            continue
        try:
            floor = int((state / "forward-from").read_text())
        except (FileNotFoundError, ValueError):
            floor = 0
        offset = max(offset, floor)
        with open(path, "rb") as stream:
            stream.seek(offset)
            raw = stream.read(8 * 1024 * 1024)
        if offset > path.stat().st_size:
            offset = path.stat().st_size
        end = raw.rfind(b"\n") + 1
        if not end:
            continue
        active = (state / "turn-active").exists() and not (state / "turn-goal").exists()
        for line in raw[:end].splitlines():
            try:
                row = json.loads(line)
            except ValueError:
                continue
            message = row.get("message") or {}
            if (active or row.get("type") != "assistant" or row.get("isSidechain")
                    or message.get("stop_reason") != "end_turn"):
                continue
            text = "".join(item.get("text", "") for item in message.get("content", [])
                           if isinstance(item, dict) and item.get("type") == "text").strip()
            if not text or not row.get("uuid"):
                continue
            body = base64.b64encode(text[:4000].encode()).decode()
            subprocess.run([gateway, "--control", config, "topics", "console-output",
                            chat, thread, row["uuid"], body], capture_output=True, timeout=30)
        offset += end
        cursor_file.write_text(json.dumps({"path": str(path), "offset": offset}))


main()
