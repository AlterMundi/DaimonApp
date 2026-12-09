#!/usr/bin/env python3
"""The one Gateway-owned Stop/UserPromptSubmit hook of a persistent Claude console.

  console-hook.py EVENTS [HUMAN_WAITING_MARKER]

It appends each hook event to the console event log (EVENTS, inside the
console state directory). On Stop, with a marker path, it also runs the
human-waiting guard's Stop side (human-waiting-hook.py, docs/human-waiting.md):
while a queued human original waits, or while the session holds its own goal,
a native /goal continuation ends with continue:false. It never blocks a Stop
and never fails the turn.
"""
import importlib.util
import json
import os
import sys
from pathlib import Path


def guard():
    spec = importlib.util.spec_from_file_location(
        "human_waiting_hook", Path(__file__).with_name("human-waiting-hook.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def decide(event, events, marker):
    """The hook's JSON answer, or None to let Claude Code decide alone."""
    if event.get("hook_event_name") != "Stop" or not marker:
        return None
    module = guard()
    state = {"marker": marker, "dir": str(Path(events).parent)}
    decision = module.stop_decision(event, state)
    if not decision:
        return None
    module.record(state["dir"], {k: v for k, v in decision.items() if k != "reason"})
    return {"continue": False, "stopReason": decision["reason"]}


def main(argv=sys.argv, stdin=sys.stdin, stdout=sys.stdout):
    try:
        event = json.loads(stdin.read() or "{}")
    except ValueError:
        event = {}
    answer = None
    try:
        keep = {k: event.get(k) for k in ("hook_event_name", "session_id", "stop_hook_active")}
        fd = os.open(argv[1], os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
        with os.fdopen(fd, "a") as log:
            log.write(json.dumps(keep) + "\n")
    except Exception:  # noqa: BLE001 - a hook never fails the console's turn
        pass
    try:
        answer = decide(event, argv[1], argv[2] if len(argv) > 2 else None)
    except Exception:  # noqa: BLE001 - a hook never fails the console's turn
        answer = None
    if answer:
        stdout.write(json.dumps(answer))
    return 0


if __name__ == "__main__":
    sys.exit(main())
