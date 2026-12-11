#!/usr/bin/env python3
"""The one Gateway-owned Stop/UserPromptSubmit hook of a persistent Claude console.

  console-hook.py EVENTS [HUMAN_WAITING_MARKER]

It appends each Stop and UserPromptSubmit event to the console event log
(EVENTS, inside the console state directory). On PostToolUse(Failure) it runs
the loop guard's tool side (human-waiting-hook.py tool_decision); a
UserPromptSubmit starts its fresh window. On Stop it runs two guards, in this
order:

1. The repetition guard's velocity breaker (docs/repetition-guard.md): when
   the console keeps relaunching itself with nobody writing (more than
   VELOCITY_CONTINUATIONS replies in a row, each less than VELOCITY_SECONDS
   after the previous one, no human prompt between them) the next
   continuation ends with continue:false. It reads only the tail of this
   session's transcript.
2. The human-waiting guard's Stop side (with the default marker path when
   settings written before the guard pass none)
   (human-waiting-hook.py, docs/human-waiting.md): while a queued human
   original waits, or while the session holds its own goal, a native /goal
   continuation ends with continue:false.

A native /goal is then paused, not cleared; the next human prompt resumes
it. It never blocks a Stop and never fails the turn.
"""
import importlib.util
import json
import os
import sys
from datetime import datetime
from pathlib import Path

VELOCITY_CONTINUATIONS = 5
VELOCITY_SECONDS = 20
TAIL_BYTES = 512 * 1024
REFUSAL = ("Repetition guard: this session kept relaunching itself every few seconds with nobody "
           "writing, so the automatic continuation was stopped. A new message resumes it.")


def _at(row):
    try:
        return datetime.fromisoformat(row["timestamp"].replace("Z", "+00:00")).timestamp()
    except (KeyError, TypeError, ValueError, AttributeError):
        return None


def _human_prompt(row):
    if row.get("type") != "user" or row.get("isMeta") or row.get("isSidechain"):
        return False
    content = (row.get("message") or {}).get("content")
    if isinstance(content, str):
        return bool(content.strip())
    return isinstance(content, list) and any(
        isinstance(item, dict) and item.get("type") == "text" for item in content)


def _reply(row):
    message = row.get("message") or {}
    return (row.get("type") == "assistant" and not row.get("isSidechain")
            and message.get("stop_reason") == "end_turn")


def fast_continuations(rows):
    """Replies in a row since the last human prompt, each < VELOCITY_SECONDS apart, minus one."""
    times = []
    for row in rows:
        if not isinstance(row, dict):
            continue
        if _human_prompt(row):
            times = []
        elif _reply(row) and _at(row) is not None:
            times.append(_at(row))
    fast = 0
    for earlier, later in zip(reversed(times[:-1]), reversed(times)):
        if later - earlier >= VELOCITY_SECONDS:
            break
        fast += 1
    return fast


def tail_rows(path, limit=TAIL_BYTES):
    try:
        with open(path, "rb") as stream:
            stream.seek(0, os.SEEK_END)
            size = stream.tell()
            stream.seek(max(0, size - limit))
            raw = stream.read()
    except (OSError, TypeError):
        return []
    lines = raw.splitlines()
    if size > limit:
        lines = lines[1:]
    rows = []
    for line in lines:
        try:
            rows.append(json.loads(line))
        except ValueError:
            continue
    return rows


def velocity(event):
    """The velocity breaker's answer, or None."""
    if fast_continuations(tail_rows(event.get("transcript_path"))) > VELOCITY_CONTINUATIONS:
        return {"continue": False, "stopReason": REFUSAL}
    return None


def guard():
    spec = importlib.util.spec_from_file_location(
        "human_waiting_hook", Path(__file__).with_name("human-waiting-hook.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# Where Gateway writes a console's human-waiting marker when its profile names
# no directory (console-worker.py human_waiting_marker uses the same default).
DEFAULT_MARKER_ROOT = Path.home() / ".local/state/dm-human-waiting"
TOOL_EVENTS = ("PostToolUse", "PostToolUseFailure")
CONSOLE_ROOT = Path.home() / ".local/state/dm-claude-console"


def decide(event, events=None, marker=None):
    """The hook's JSON answer, or None to let Claude Code decide alone."""
    name = event.get("hook_event_name")
    if events is None and name != "Stop":
        return None  # no console state directory: nothing to count
    if name == "UserPromptSubmit":
        module = guard()
        module.reset_tool_guard(str(Path(events).parent), event.get("session_id"))
        if module.prompt_is_human(str(Path(events).parent)):
            # Only a human message closes this session's open loop incident.
            module.spool_alert(str(Path(events).parent), event.get("session_id"), "human_prompt")
        return None
    if name in TOOL_EVENTS:
        module = guard()
        state = {"dir": str(Path(events).parent)}
        decision = module.tool_decision(event, state)
        if not decision:
            return None
        module.record(state["dir"], {k: v for k, v in decision.items() if k not in ("reason", "stop")})
        if decision["stop"]:
            module.spool_alert(state["dir"], event.get("session_id"), decision["decision"], decision)
            return {"continue": False, "stopReason": decision["reason"]}
        # The same failure repeating is a stuck loop for the pool, even before the stop.
        module.pool_loop_verdict(state["dir"], event.get("session_id"), decision["decision"])
        return {"decision": "block", "reason": decision["reason"]}
    if name != "Stop":
        return None
    answer = velocity(event)
    if answer or events is None:
        if answer and events is not None:
            guard().spool_alert(str(Path(events).parent), event.get("session_id"), "velocity")
        return answer
    if not marker:
        # Settings written before the guard name only EVENTS, and a running
        # console keeps them until it restarts. Its Stop side still runs (goal
        # loop check, repetition, own hold, refused operation) with the default marker.
        marker = str(DEFAULT_MARKER_ROOT / f"{Path(events).parent.name}.json")
    module = guard()
    state = {"marker": marker, "dir": str(Path(events).parent)}
    decision = module.stop_decision(event, state)
    if not decision:
        return None
    module.record(state["dir"], {k: v for k, v in decision.items() if k != "reason"})
    module.spool_alert(state["dir"], event.get("session_id"), decision["decision"], decision)
    return {"continue": False, "stopReason": decision["reason"]}


def console_of(session, root=CONSOLE_ROOT):
    """The console state directory whose native session is SESSION, or None."""
    if not isinstance(session, str) or not session:
        return None
    for native in Path(root).glob("*/native-session"):
        try:
            if native.read_text().strip() == session:
                return native.parent
        except OSError:
            continue
    return None


def dispatch(event, stdout, root=CONSOLE_ROOT):
    """Tool hooks installed once in a seat's user settings (which Claude Code
    reloads while it runs) for consoles started before the console settings
    carried them: run the console's own hook, unless its settings already do."""
    state = console_of(event.get("session_id"), root)
    if state is None:
        return 0
    try:
        hooks = json.loads((state / "settings.json").read_text()).get("hooks") or {}
    except (OSError, ValueError):
        hooks = {}
    if event.get("hook_event_name") in hooks:
        return 0
    spec = importlib.util.spec_from_file_location("console_hook_live", state / "adapter" / "console-hook.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    answer = module.decide(event, str(state / "events.jsonl"), None)
    if answer:
        stdout.write(json.dumps(answer))
    return 0


def main(argv=sys.argv, stdin=sys.stdin, stdout=sys.stdout):
    try:
        event = json.loads(stdin.read() or "{}")
    except ValueError:
        event = {}
    if len(argv) > 1 and argv[1] == "--dispatch":
        try:
            return dispatch(event, stdout, Path(argv[2]) if len(argv) > 2 else CONSOLE_ROOT)
        except Exception:  # noqa: BLE001 - a hook never fails the turn
            return 0
    answer = None
    try:
        answer = decide(event, argv[1], argv[2] if len(argv) > 2 else None)
    except Exception:  # noqa: BLE001 - a hook never fails the console's turn
        answer = None
    if event.get("hook_event_name") not in TOOL_EVENTS:  # the event log keeps Stop and UserPromptSubmit
        try:
            keep = {k: event.get(k) for k in ("hook_event_name", "session_id", "stop_hook_active")}
            if answer and answer.get("stopReason") == REFUSAL:
                keep["repetition_guard"] = "velocity"
            fd = os.open(argv[1], os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
            with os.fdopen(fd, "a") as log:
                log.write(json.dumps(keep) + "\n")
        except Exception:  # noqa: BLE001 - a hook never fails the console's turn
            pass
    if answer:
        stdout.write(json.dumps(answer))
    return 0


if __name__ == "__main__":
    sys.exit(main())
