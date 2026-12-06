#!/usr/bin/env python3
"""Forward a persistent console's replies made outside Gateway turns.

Runs beside the console (same systemd unit). While a Gateway turn is active
(`turn-active` exists) the worker owns delivery; otherwise each finished
assistant reply (end_turn, main thread) is posted to the topic through
Gateway's owner control, with the message uuid as dedup source.

With the account pool file as a sixth argument it also records every typed
provider refusal in the transcript for the slot the console runs on, also
while no Gateway turn is collecting (a native goal or a queued reply that
continues after a turn closed).
"""
import base64
import importlib.util
import json
import subprocess
import sys
import time
from pathlib import Path


def transcript(state):
    try:
        return Path((state / "transcript-path").read_text().strip())
    except FileNotFoundError:
        return None


def load_cursor(cursor_file, path):
    """The cursor belongs to one transcript; another transcript starts at its end."""
    try:
        saved = json.loads(cursor_file.read_text())
        if isinstance(saved, dict) and saved.get("path") == str(path):
            return int(saved["offset"])
    except (FileNotFoundError, ValueError, KeyError, TypeError):
        pass
    return path.stat().st_size if path and path.exists() else 0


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


def main(state, chat, thread, gateway, config, pool_file=None):
    cursor_file = state / "forwarder-cursor"
    path = transcript(state)
    offset = load_cursor(cursor_file, path)
    current = path
    while True:
        time.sleep(2)
        path = transcript(state)
        if path != current:
            current, offset = path, load_cursor(cursor_file, path)
        if not path or not path.exists():
            continue
        try:
            floor = int((state / "forward-from").read_text())
        except (FileNotFoundError, ValueError):
            floor = 0
        size = path.stat().st_size
        # The cursor reads every row once for refusals; the forward floor only
        # skips delivery of replies a Gateway turn already collected.
        offset = min(offset, size)
        with open(path, "rb") as stream:
            stream.seek(offset)
            raw = stream.read(8 * 1024 * 1024)
        end = raw.rfind(b"\n") + 1
        if not end:
            continue
        lines = raw[:end].splitlines(keepends=True)
        rows = []
        for line in lines:
            try:
                rows.append(json.loads(line))
            except ValueError:
                rows.append(None)
        record_limits(pool_file, path, [row for row in rows if row is not None])
        active = (state / "turn-active").exists()
        position = offset
        for line, row in zip(lines, rows):
            start, position = position, position + len(line)
            if start < floor or row is None:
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


if __name__ == "__main__":
    main(Path(sys.argv[1]), *sys.argv[2:6], *(sys.argv[6:7] or [None]))
