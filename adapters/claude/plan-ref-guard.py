#!/usr/bin/env python3
"""PreToolUse guard: a subagent or workflow launch cites its work record item.

Claude Code runs this for Agent, Task and Workflow calls. A launch whose input
has no "Plan-Ref: <item>" line is refused with the one-line fix. Read-only
research agents are exempt. With a configured record the item is checked with
work_record.py ref (local, bounded); otherwise only its form is checked. Any
failure of the guard itself allows the call and is logged, so a broken guard
never stops a conversation.

    plan-ref-guard.py EVENTS_LOG [RECORD_ROOT COMMAND...]
"""
import json
import os
import re
import subprocess
import sys

GUARDED = {"Agent", "Task", "Workflow"}
EXEMPT = {"Explore", "Plan", "claude-code-guide", "web-fetch", "statusline-setup"}
LINE = re.compile(r"(?im)^[ \t>*_-]*Plan-Ref:[ \t]*([^\s]+)")
FORM = re.compile(r"(?i)^(?:[a-z][a-z0-9]{0,11}-[0-9a-f]{8,32}|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$")
FIX = ('Work launch needs a plan reference: add a first line "Plan-Ref: <item>" (e.g. cg-1a2b3c4d), '
       'or record the agreement first with work_record.py new "<what we agreed>".')
REASONS = {3: "is closed", 4: "has its state in conflict", 2: "is not in the work record"}


def deny(reason):
    return {"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny",
                                   "permissionDecisionReason": reason}}


def decide(event, record=None, timeout=10):
    if event.get("tool_name") not in GUARDED:
        return None
    tool_input = event.get("tool_input") or {}
    if tool_input.get("subagent_type") in EXEMPT:
        return None
    found = LINE.search("\n".join(str(v) for v in tool_input.values() if isinstance(v, str)))
    if not found:
        return deny(FIX)
    reference = found.group(1).rstrip(".,;)")
    if not FORM.match(reference):
        return deny(f"Plan-Ref {reference} is not a work record item. {FIX}")
    if record:
        root, command = record
        result = subprocess.run([*command, "ref", reference, "--root", root], capture_output=True,
                                text=True, timeout=timeout)
        if result.returncode in REASONS:
            return deny(f"Plan-Ref {reference} {REASONS[result.returncode]}. {FIX}")
        if result.returncode:
            raise RuntimeError(f"work record unavailable: {result.stderr.strip()[:200]}")
    return None


def log(path, entry):
    try:
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
        with os.fdopen(fd, "a") as handle:
            handle.write(json.dumps(entry) + "\n")
    except OSError:
        pass


def main(argv):
    events = argv[1] if len(argv) > 1 else os.devnull
    record = (argv[2], argv[3:]) if len(argv) > 3 else None
    try:
        verdict = decide(json.loads(sys.stdin.read() or "{}"), record)
    except Exception as exc:  # a broken guard allows the call and leaves a trace
        log(events, {"hook_event_name": "PreToolUse", "plan_ref_guard": "error", "detail": str(exc)[:300]})
        return 0
    if verdict:
        log(events, {"hook_event_name": "PreToolUse", "plan_ref_guard": "denied"})
        sys.stdout.write(json.dumps(verdict))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
