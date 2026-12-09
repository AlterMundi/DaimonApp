#!/usr/bin/env python3
"""Keep a console from holding a waiting human, and honour the session's own goal hold.

Installed by the console worker as the PreToolUse hook (see docs/human-waiting.md):

  human-waiting-hook.py pre MARKER STATE

MARKER is the per-console file Gateway writes while a paired human original
waits for this console (telecodex.human-waiting/v1); STATE is the console's
state directory, where the session's own goal hold (own-goal.json) lives.

PreToolUse refuses blocking tools once a queued human original waited 20 s,
and every tool of the main thread after 60 s (the next tool boundary) unless
the running Gateway turn is itself driven by the human; subagents keep
working. Originals already pasted into the turn (steering) never refuse tools.

The Stop side (`stop_decision`) runs inside the console's one Stop hook,
console-hook.py: it never blocks, and ends a native /goal continuation with
continue:false while a queued human original waits or the session holds its
own goal. Nothing here reads or sends a message, interrupts a tool, or stops
anything else.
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
HOLDING = {"pause", "resume", "clear", "complete", "set"}
TAIL = 4 * 1024 * 1024
DECISIONS_LIMIT = 256 * 1024


def waiting(marker, now=None):
    """(count, age seconds, human) of the queued originals in a valid marker, or None.

    Originals already pasted into the running turn (steering) are taken at its
    next tool boundary; they never count here."""
    now = time.time() if now is None else now
    try:
        value = json.loads(Path(marker).read_text())
    except (OSError, ValueError):
        return None
    if not isinstance(value, dict) or value.get("schema") != "telecodex.human-waiting/v1":
        return None
    count, oldest, until = value.get("queued"), value.get("queuedOldestCapturedAt"), value.get("validUntil")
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
    human_turn = (Path(state["dir"]) / "turn-human").exists()
    if age < BOUNDARY_AFTER or human_turn:
        # A turn the human drives keeps its ordinary tools; only waits are refused.
        if name not in BLOCKING:
            return None
        if name in BACKGROUND and tool.get("run_in_background") is True:
            return None
    return {"decision": "refused", "tool": name, "count": count, "age": age,
            "reason": notice(count, age, human)}


def tail_rows(transcript, limit=TAIL):
    """(rows, end offset) of the transcript tail; ([], None) when unreadable."""
    try:
        with open(transcript, "rb") as stream:
            stream.seek(0, os.SEEK_END)
            size = stream.tell()
            start = max(0, size - limit)
            stream.seek(start)
            raw = stream.read()
    except (OSError, TypeError):
        return [], None
    rows, position = [], start
    for line in raw.splitlines(keepends=True):
        here, position = position, position + len(line)
        try:
            row = json.loads(line)
        except ValueError:
            continue
        if isinstance(row, dict):
            rows.append((here, row))
    return rows, size


COMMAND_PREFIXES = ("<command-", "<local-command", "Stop hook feedback", "[Request interrupted")


def typed_prompt(row):
    """A prompt typed or pasted into the console (a human message, a Gateway
    original or steer), not a hook, tool result or slash command."""
    if row.get("type") != "user" or row.get("isMeta") or row.get("isSidechain"):
        return False
    content = (row.get("message") or {}).get("content")
    if isinstance(content, list):
        content = "".join(item.get("text", "") for item in content
                          if isinstance(item, dict) and item.get("type") == "text")
    return isinstance(content, str) and bool(content.strip()) and not content.lstrip().startswith(COMMAND_PREFIXES)


def goal_state(transcript):
    """The main thread's active native goal as {condition, id, offset} (id: the
    uuid of the goal_status row that set it, offset: the transcript size read),
    or None when no goal is active or the transcript is unreadable."""
    rows, size = tail_rows(transcript)
    active = None
    for _, row in rows:
        status = row.get("attachment")
        if (row.get("type") != "attachment" or row.get("isSidechain") or not isinstance(status, dict)
                or status.get("type") != "goal_status"):
            continue
        if status.get("met") is True or status.get("failed"):
            active = None
        elif status.get("met") is False and isinstance(status.get("condition"), str):
            if status.get("sentinel") is True or active is None or active["condition"] != status["condition"]:
                active = {"condition": status["condition"], "id": row.get("uuid")}
    if active is not None:
        active["offset"] = size
    return active


def prompt_since(transcript, offset):
    rows, _ = tail_rows(transcript)
    return any(here >= offset and typed_prompt(row) for here, row in rows)


def own_hold(state_dir, goal, transcript):
    """The session's own hold on this exact goal. A hold on another goal (a new
    /goal, also the human's with the same text) or one followed by a typed
    prompt (the human's next message) no longer applies and is removed."""
    path = Path(state_dir) / OWN_GOAL
    try:
        hold = json.loads(path.read_text())
    except (OSError, ValueError):
        return None
    if not isinstance(hold, dict) or hold.get("action") not in HOLDING:
        return None
    stale = (hold.get("goalId") != goal["id"]
             or (isinstance(hold.get("offset"), int) and prompt_since(transcript, hold["offset"])))
    if stale:
        if hold.get("action") in ("pause", "resume") or hold.get("goalId") != goal["id"]:
            remove_if(path, hold.get("operation"))
        return None
    return hold


def remove_if(path, operation):
    """Remove the hold only while it is still the one that was read."""
    try:
        current = json.loads(Path(path).read_text())
        if current.get("operation") == operation:
            Path(path).unlink()
    except (OSError, ValueError, AttributeError):
        pass


REPEAT_CONTINUATIONS = 3
REPEAT_SIMILARITY = 0.9
BLOCKED = "out-of-turn-blocked.json"


def _norm(text):
    return " ".join(text.lower().split())


def near_identical(first, second):
    a, b = _norm(first), _norm(second)
    if len(a) < 20 or len(b) < 20:
        return a == b
    import difflib
    return difflib.SequenceMatcher(None, a, b, autojunk=False).ratio() >= REPEAT_SIMILARITY


def replies_since_prompt(rows):
    """Main-thread final replies since the last typed prompt, oldest first."""
    replies = []
    for _, row in rows:
        if typed_prompt(row):
            replies = []
        elif row.get("type") == "assistant" and not row.get("isSidechain"):
            message = row.get("message") or {}
            if message.get("stop_reason") == "end_turn":
                text = "".join(item.get("text", "") for item in message.get("content", [])
                               if isinstance(item, dict) and item.get("type") == "text").strip()
                if text:
                    replies.append(text)
    return replies


def repeating(transcript):
    """More than REPEAT_CONTINUATIONS automatic continuations in a row whose
    replies are near-identical to the one before: the goal makes no progress."""
    rows, _ = tail_rows(transcript)
    replies = replies_since_prompt(rows)[-(REPEAT_CONTINUATIONS + 1):]
    return (len(replies) == REPEAT_CONTINUATIONS + 1
            and all(near_identical(a, b) for a, b in zip(replies, replies[1:])))


def out_of_turn_blocked(state_dir, transcript):
    """A Gateway operation the goal needs was refused because no Gateway turn
    is open, and nobody typed a prompt since: continuing cannot progress."""
    path = Path(state_dir) / BLOCKED
    try:
        blocked = json.loads(path.read_text())
    except (OSError, ValueError):
        return None
    offset = blocked.get("offset") if isinstance(blocked, dict) else None
    if not isinstance(offset, int) or prompt_since(transcript, offset):
        try:
            path.unlink()
        except OSError:
            pass
        return None
    return blocked.get("operation") if isinstance(blocked.get("operation"), str) else "controller"


def stop_decision(event, state, now=None):
    goal = goal_state(event.get("transcript_path"))
    if not goal:
        return None  # No native goal: Claude stops by itself, nothing to change.
    blocked = out_of_turn_blocked(state["dir"], event.get("transcript_path"))
    if blocked:
        return {"decision": "goal_blocked", "operation": blocked,
                "reason": f"{GUARD_PREFIX} the goal's next step ({blocked}) needs a Gateway turn, which "
                          "this console does not have now; goal paused until the next message."}
    if repeating(event.get("transcript_path")):
        return {"decision": "goal_repeating",
                "reason": f"{GUARD_PREFIX} the goal repeated a near-identical reply "
                          f"{REPEAT_CONTINUATIONS} times in a row; goal paused until the next message."}
    hold = own_hold(state["dir"], goal, event.get("transcript_path"))
    if hold is not None and hold.get("action") != "resume":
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
