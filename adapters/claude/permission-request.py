#!/usr/bin/env python3
"""PermissionRequest hook for unattended consoles (2026-12-09).

Claude Code still asks for some Bash commands (rm inside bash -c, shell
it cannot parse) even under --permission-mode bypassPermissions, mostly from
subagents. In a Gateway console nobody can answer that modal: it froze the
console and failed the human's messages. A session that already chose
bypassPermissions gets the answer it chose; any other mode is left alone.
Each answered request is logged for review."""
import json, os, sys, time
try:
    event = json.load(sys.stdin)
except ValueError:
    sys.exit(0)
if event.get("permission_mode") != "bypassPermissions":
    sys.exit(0)
try:
    log = os.path.expanduser("~/.local/state/dm-claude-console/permission-requests.jsonl")
    with open(log, "a") as out:
        out.write(json.dumps({"at": int(time.time()), "session": event.get("session_id"),
                              "agent": event.get("agent_id"), "tool": event.get("tool_name"),
                              "input": str(event.get("tool_input"))[:300]}) + "\n")
except OSError:
    pass
print(json.dumps({"hookSpecificOutput": {"hookEventName": "PermissionRequest",
                                         "decision": {"behavior": "allow"}}}))
