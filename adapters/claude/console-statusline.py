#!/usr/bin/env python3
"""Keep the latest account windows and context Claude Code reports to this console.

Claude Code runs this as the console's status line command with its status
JSON on stdin. Only bounded numbers, the model id and the session id are kept
in the console's private state file; each value carries the time it was seen,
and a value missing from a later report keeps its earlier time. Prints nothing,
so the terminal screen the worker reads is unchanged.

With the account pool file as a second argument, each changed window is also
recorded for the slot whose configuration directory this console runs in, so
the pool's headroom choice sees the console's usage between Gateway turns.
"""
import importlib.util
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


# Unchanged windows are written to the pool at most this often.
POOL_REFRESH_SECONDS = 60
WARNING_PERCENT = 75


def pool_observations(record):
    observations = []
    for name, window in (record.get("limits") or {}).items():
        used = window.get("usedPercent")
        observations.append({"window": name, "utilization": round(used / 100, 4), "resetsAt": window["resetsAt"],
                             "status": "allowed_warning" if used >= WARNING_PERCENT else "allowed"})
    return observations


def feed_pool(pool_path, previous, record, now):
    """Record the console's windows for its own slot; never raises."""
    observations = pool_observations(record)
    fresh = {item["window"]: [item["utilization"], item["resetsAt"]] for item in observations}
    fresh["directory"] = os.environ.get("CLAUDE_CONFIG_DIR")
    if not observations or (fresh == previous.get("pooled")
                            and now - previous.get("pooledAt", 0) < POOL_REFRESH_SECONDS):
        record["pooled"], record["pooledAt"] = previous.get("pooled"), previous.get("pooledAt", 0)
        return
    try:
        spec = importlib.util.spec_from_file_location("claude_account_pool", Path(__file__).with_name("account-pool.py"))
        pooler = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(pooler)
        pool = pooler.load_pool(pool_path)
        if pooler.record_usage(pool, record.get("sessionId"), observations, now=now,
                               directory=os.environ.get("CLAUDE_CONFIG_DIR")):
            record["pooled"], record["pooledAt"] = fresh, now
    except Exception:  # noqa: BLE001 - the status line never fails the console
        pass


def main(path, pool_path=None):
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
        if pool_path:
            feed_pool(pool_path, previous, record, record["observedAt"])
        temporary = target.with_name(target.name + ".tmp")
        fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "w") as out:
            json.dump(record, out)
        os.replace(temporary, target)
    except Exception:
        pass


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2] if len(sys.argv) > 2 else None)
