#!/usr/bin/env python3
"""Keep the latest account windows and context Claude Code reports to this console.

Claude Code runs this as the console's status line command with its status
JSON on stdin. Only bounded numbers, the model id and the session id are kept
in the console's private state file; each value carries the time it was seen,
and a value missing from a later report keeps its earlier time. Prints nothing,
so the terminal screen the worker reads is unchanged.
"""
import json
import os
from pathlib import Path
import re
import sys
import time

UUID = re.compile(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}")
MODEL = re.compile(r"[A-Za-z0-9._\[\]-]{1,160}")


def number(value, low, high):
    return type(value) in (int, float) and low <= value <= high


def seconds(value):
    if not number(value, 1, 10**14):
        return None
    # Accept either Unix seconds or milliseconds.
    return int(value / 1000) if value > 10**11 else int(value)


def merge(previous, event, now):
    record = {key: previous[key] for key in ("sessionId", "model", "limits", "context") if key in previous}
    record["observedAt"] = now
    if isinstance(event.get("session_id"), str) and UUID.fullmatch(event["session_id"]):
        if record.get("sessionId") != event["session_id"]:
            record.pop("context", None)
        record["sessionId"] = event["session_id"]
    model = (event.get("model") or {}).get("id") if isinstance(event.get("model"), dict) else None
    if isinstance(model, str) and MODEL.fullmatch(model):
        record["model"] = model
    limits = dict(record.get("limits") or {})
    reported = event.get("rate_limits") if isinstance(event.get("rate_limits"), dict) else {}
    for name in ("five_hour", "seven_day"):
        window = reported.get(name)
        if not isinstance(window, dict) or not number(window.get("used_percentage"), 0, 100):
            continue
        reset = seconds(window.get("resets_at"))
        if reset is None:
            continue
        limits[name] = {"usedPercent": round(float(window["used_percentage"]), 1), "resetsAt": reset,
                        "observedAt": now}
    if limits:
        record["limits"] = limits
    context = event.get("context_window") if isinstance(event.get("context_window"), dict) else {}
    if number(context.get("used_percentage"), 0, 100):
        record["context"] = {"usedPercent": round(float(context["used_percentage"]), 1), "observedAt": now}
    return record


def main(path):
    target = Path(path)
    try:
        event = json.loads(sys.stdin.read(256 * 1024) or "{}")
        if not isinstance(event, dict):
            return
        try:
            previous = json.loads(target.read_text())
            previous = previous if isinstance(previous, dict) else {}
        except (OSError, ValueError):
            previous = {}
        record = merge(previous, event, int(time.time()))
        temporary = target.with_name(target.name + ".tmp")
        fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "w") as out:
            json.dump(record, out)
        os.replace(temporary, target)
    except Exception:
        pass


if __name__ == "__main__":
    main(sys.argv[1])
