#!/usr/bin/env python3
"""Append one Claude Code hook event (stdin JSON) to the console event log."""
import json
import os
import sys

try:
    event = json.loads(sys.stdin.read() or "{}")
    keep = {k: event.get(k) for k in ("hook_event_name", "session_id", "stop_hook_active")}
    fd = os.open(sys.argv[1], os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
    with os.fdopen(fd, "a") as log:
        log.write(json.dumps(keep) + "\n")
except Exception:
    pass
sys.exit(0)
