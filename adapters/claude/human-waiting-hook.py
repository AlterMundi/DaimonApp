#!/usr/bin/env python3
"""Keep a console from holding a waiting human, and honour the session's own goal hold.

Installed by the console worker as a Claude Code hook (see docs/human-waiting.md):

  human-waiting-hook.py pre  MARKER STATE   PreToolUse
  human-waiting-hook.py stop MARKER STATE   Stop

MARKER is the per-console file Gateway writes while a paired human original
waits for this console (telecodex.human-waiting/v1); STATE is the console's
state directory, where the session's own goal hold (own-goal.json) lives.

PreToolUse refuses blocking tools once a human waited 20 s and every tool of
the main thread after 60 s (the next tool boundary); subagents keep working.
Stop never blocks: while a human waits, or while the session holds its own
goal, it ends a native /goal continuation with continue:false. Nothing here
reads or sends a message, interrupts a tool, or stops anything else.
"""
import json
import os
import sys
import time
from pathlib import Path

BLOCK_AFTER = 20
BOUNDARY_AFTER = 60
# Tools that wait or keep the turn open; a background launch is allowed.
BLOCKING = {"Poll", "REPL", "Bash", "Agent", "Task", "Monitor", "Workflow", "TaskOutput", "Sleep"}
BACKGROUND = {"Bash", "Agent", "Task"}
GUARD_PREFIX = "[human-waiting guard]"
OWN_GOAL = "own-goal.json"
HOLDING = {"pause", "clear", "complete", "set"}
TAIL = 4 * 1024 * 1024
DECISIONS_LIMIT = 256 * 1024


def waiting(marker, now=None):
    """(count, age seconds, human) of a valid marker, or None."""
    now = time.time() if now is None else now
    try:
        value = json.loads(Path(marker).read_text())
    except (OSError, ValueError):
        return None
    if not isinstance(value, dict) or value.get("schema") != "telecodex.human-waiting/v1":
        return None
    count, oldest, until = value.get("count"), value.get("oldestCapturedAt"), value.get("validUntil")
    if not (isinstance(count, int) and count > 0 and isinstance(oldest, (int, float))
            and isinstance(until, (int, float)) and now <= until):
        return None
    human = value.get("human") if isinstance(value.get("human"), str) and value["human"].strip() else None
    return count, max(0, int(now - oldest)), human


def notice(count, age, human):
    who = human or "The human"
    plural = "msg" if count == 1 else "msgs"
    return (f"{who} is waiting ({count} {plural}, {age}s): reply now, end the turn; "
            "continue work in the next turn or in subagents.")


def pre_decision(event, state, now=None):
    if event.get("agent_id"):
        return None  # A subagent's own tool calls never hold the main conversation.
    found = waiting(state["marker"], now)
    if found is None:
        return None
    count, age, human = found
    if age < BLOCK_AFTER:
        return None
    name = event.get("tool_name") or ""
    tool = event.get("tool_input") if isinstance(event.get("tool_input"), dict) else {}
    if age < BOUNDARY_AFTER:
        if name not in BLOCKING:
            return None
        if name in BACKGROUND and tool.get("run_in_background") is True:
            return None
    return {"decision": "refused", "tool": name, "count": count, "age": age,
            "reason": notice(count, age, human)}


def goal_state(transcript):
    """The active native goal condition of the main thread, None when none is
    active, or False when the transcript cannot be read."""
    try:
        with open(transcript, "rb") as stream:
            stream.seek(0, os.SEEK_END)
            size = stream.tell()
            stream.seek(max(0, size - TAIL))
            raw = stream.read()
    except (OSError, TypeError):
        return False
    active = None
    for line in raw.splitlines():
        try:
            row = json.loads(line)
        except ValueError:
            continue
        status = row.get("attachment") if isinstance(row, dict) else None
        if (row.get("type") != "attachment" or row.get("isSidechain") or not isinstance(status, dict)
                or status.get("type") != "goal_status"):
            continue
        if status.get("met") is True or status.get("failed"):
            active = None
        elif status.get("met") is False and isinstance(status.get("condition"), str):
            active = status["condition"]
    return active


def own_hold(state_dir, condition):
    """The session's own goal hold for this condition, removing a stale one."""
    path = Path(state_dir) / OWN_GOAL
    try:
        hold = json.loads(path.read_text())
    except (OSError, ValueError):
        return None
    if not isinstance(hold, dict) or hold.get("action") not in HOLDING:
        return None
    if hold.get("condition") != condition:
        if condition is not None and hold.get("action") in ("pause", "clear", "complete"):
            # A new goal replaced the held one: the hold no longer applies.
            try:
                path.unlink()
            except OSError:
                pass
        return None
    return hold


def stop_decision(event, state, now=None):
    condition = goal_state(event.get("transcript_path"))
    if not condition:
        return None  # No native goal: Claude stops by itself, nothing to change.
    hold = own_hold(state["dir"], condition)
    if hold is not None:
        return {"decision": "goal_held", "action": hold.get("action"),
                "reason": f"{GUARD_PREFIX} goal held by the session itself ({hold.get('action')})."}
    found = waiting(state["marker"], now)
    if found is None:
        return None
    count, age, human = found
    return {"decision": "goal_yield", "count": count, "age": age,
            "reason": f"{GUARD_PREFIX} {notice(count, age, human)}"}


def record(state_dir, entry):
    try:
        path = Path(state_dir) / "human-waiting-decisions.jsonl"
        if path.exists() and path.stat().st_size > DECISIONS_LIMIT:
            path.replace(path.with_name(path.name + ".1"))
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
        with os.fdopen(fd, "a") as log:
            log.write(json.dumps({"at": int(time.time()), **entry}) + "\n")
    except OSError:
        pass


def main(argv, stdin=sys.stdin, stdout=sys.stdout):
    mode, marker, state_dir = argv[1:4]
    try:
        event = json.loads(stdin.read() or "{}")
    except ValueError:
        event = {}
    state = {"marker": marker, "dir": state_dir}
    if mode == "pre":
        decision = pre_decision(event, state)
        if decision:
            record(state_dir, {k: v for k, v in decision.items() if k != "reason"})
            stdout.write(json.dumps({"hookSpecificOutput": {
                "hookEventName": "PreToolUse", "permissionDecision": "deny",
                "permissionDecisionReason": decision["reason"]}}))
    elif mode == "stop":
        decision = stop_decision(event, state)
        if decision:
            record(state_dir, {k: v for k, v in decision.items() if k != "reason"})
            # Never "block": the turn ends here and the native goal does not continue.
            stdout.write(json.dumps({"continue": False, "stopReason": decision["reason"]}))
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv))
    except Exception:  # noqa: BLE001 - a hook failure must never hold the console
        sys.exit(0)
