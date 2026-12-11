#!/usr/bin/env python3
"""Expose the owning Gateway turn's scoped controller to interactive Claude."""
import json
import os
import re
from pathlib import Path
import socket
import sys
import time
import uuid

LIMIT = 128 * 1024
NO_TURN = ("No Gateway turn holds this console's controller right now, so nothing was sent. "
           "The controller is available while a Gateway turn that grants it is open in this "
           "console; native work that continues after that turn has none. A native goal that "
           "needs this step is re-armed by Gateway as a Gateway goal turn at its next stop, "
           "where this call works; say what is pending and end the turn.")


class NotSent(Exception):
    """The controller socket refused the call before any byte left."""


def read_message(stream):
    line = stream.readline(LIMIT + 1)
    if not line:
        return None
    if len(line) > LIMIT or not line.endswith(b"\n"):
        raise ValueError("Controller message exceeds bound")
    message = json.loads(line)
    if not isinstance(message, dict):
        raise ValueError("Expected a controller object")
    return message


GOAL_ACTIONS = ("set", "status", "pause", "resume", "complete", "clear")
GOAL_TOOL = {
    "name": "session_goal",
    "description": ("Manage your own goal without the human typing /goal: set or update it (with a "
                    "condition), pause, resume, mark it complete, clear it or read its status. Defaults "
                    "to this topic; selector names another owned topic of this being (or general). Gateway "
                    "types the native /goal into this console at its next turn boundary, announces it in "
                    "the topic as set by you and shows it in /status. The human's /goal always overrides it. "
                    "Blocked (a step that cannot be done from here)? Call pause with no selector: it "
                    "works inside native goal continuations, ends the loop at the next stop and is "
                    "announced. Your own goal in this console works in any circumstance, also without a Gateway "
                    "turn (native goal continuations): pause and resume act at once through the Stop "
                    "hook; clear, complete and set are typed into this console when it is idle; each "
                    "change is announced in the topic."),
    "inputSchema": {"type": "object", "required": ["action"], "additionalProperties": False,
                    "properties": {"action": {"type": "string", "enum": list(GOAL_ACTIONS)},
                                   "condition": {"type": "string", "minLength": 1, "maxLength": 4000},
                                   "selector": {"type": "string", "minLength": 1, "maxLength": 128}}},
}


def goal_arguments(arguments):
    """The session_goal controller arguments, or ValueError for an invalid call."""
    if not isinstance(arguments, dict) or not set(arguments) <= {"action", "condition", "selector"}:
        raise ValueError("Expected action, optional condition and selector")
    if arguments.get("action") not in GOAL_ACTIONS:
        raise ValueError("Unknown goal action")
    for field, limit in (("condition", 4000), ("selector", 128)):
        value = arguments.get(field)
        if value is not None and (not isinstance(value, str) or not value.strip() or len(value) > limit):
            raise ValueError("Invalid goal " + field)
    return arguments


OWN_GOAL = "own-goal.json"
REFUSED = re.compile(r'admitted\\*"\s*:\s*false')


def _guard():
    import importlib.util
    spec = importlib.util.spec_from_file_location(
        "human_waiting_hook", Path(__file__).with_name("human-waiting-hook.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _text(value):
    return {"content": [{"type": "text", "text": json.dumps(value)}]}


def own_goal(state, arguments, via_gateway=False):
    """Apply a session's change to its OWN native goal in this console, in any
    circumstance: no Gateway turn is needed. The hold is tied to the exact
    goal (the uuid of its goal_status row) and ends with the next typed
    prompt, so a new /goal, also the human's, always overrides it. The Stop
    hook holds the goal from the next Stop on (pause, clear, complete, set);
    the console forwarder types the native /goal after Gateway confirmed the
    topic is not held by a Coordinated Stop, and announces each change in the
    topic. When a Gateway turn took the change, Gateway types and announces it."""
    state = Path(state)
    guard = _guard()
    action = arguments["action"]
    path = state / OWN_GOAL
    try:
        transcript = Path((state / "transcript-path").read_text().strip())
    except OSError:
        transcript = None
    goal = guard.goal_state(transcript) if transcript else None
    try:
        held = json.loads(path.read_text())
    except (OSError, ValueError):
        held = None
    if action == "status":
        hold = held.get("action") if isinstance(held, dict) else None
        return _text({"kind": "own_goal_status", "condition": goal and goal["condition"], "hold": hold})
    if action == "set" and not arguments.get("condition"):
        raise ValueError("Invalid goal condition")
    if action in ("pause", "resume", "clear", "complete") and goal is None:
        return _text({"kind": "own_goal", "applied": False, "reason": "no_active_native_goal"})
    if action == "resume" and not (isinstance(held, dict) and held.get("action") == "pause"
                                   and held.get("goalId") == goal["id"]):
        return _text({"kind": "own_goal", "applied": False, "reason": "goal_not_paused_by_this_session"})
    record = {"schema": "own-goal/v2", "operation": str(uuid.uuid4()), "action": action,
              "condition": goal and goal["condition"], "goalId": goal and goal["id"],
              "offset": goal["offset"] if goal else None,
              "at": int(time.time()), "via": "gateway" if via_gateway else "local"}
    if action == "set":
        record["newCondition"] = arguments["condition"]
    temporary = state / f"{OWN_GOAL}.{os.getpid()}.tmp"
    fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as stream:
        stream.write(json.dumps(record))
    os.replace(temporary, path)
    effect = {"pause": "Continuations stop from the next Stop on until resume or the next message.",
              "resume": "The hold is lifted; the goal continues at its next turn.",
              "clear": "Continuations stop now; the console clears the native goal when idle.",
              "complete": "Continuations stop now; the console clears the native goal when idle.",
              "set": "The console sets the new native goal when idle, unless a Coordinated Stop holds the topic."}[action]
    return _text({"kind": "own_goal", "applied": True, "operation": record["operation"], "action": action,
                  "effect": effect, "announced": "in this topic by the console"})


def record_out_of_turn(path, params):
    """Note an operation refused for lack of a Gateway turn, so the Stop hook
    pauses a native goal that cannot progress instead of continuing it."""
    try:
        state = Path(path).parent
        transcript = Path((state / "transcript-path").read_text().strip())
        arguments = params.get("arguments") if isinstance(params.get("arguments"), dict) else {}
        operation = arguments.get("operation") if params.get("name") == "interaction_controller" else params.get("name")
        operation = operation if isinstance(operation, str) and len(operation) <= 64 else "controller"
        value = {"operation": operation, "offset": transcript.stat().st_size, "at": int(time.time())}
        temporary = state / f"out-of-turn-blocked.json.{os.getpid()}.tmp"
        temporary.write_text(json.dumps(value))
        os.replace(temporary, state / "out-of-turn-blocked.json")
    except (OSError, ValueError, AttributeError):
        pass


def own_topic(arguments):
    return arguments.get("selector") in (None, "self", "this")


def call(path, params):
    arguments = params.get("arguments", {})
    if params.get("name") == GOAL_TOOL["name"]:
        goal = goal_arguments(arguments)
        if own_topic(goal) and (Path(path).parent / "transcript-path").exists():
            # The session's own goal in this console: applied here, with or
            # without a Gateway turn. Pause and resume are local only; other
            # changes also reach Gateway when a turn is open, for its record.
            if goal["action"] in ("pause", "resume", "status"):
                return own_goal(Path(path).parent, goal)
            try:
                forwarded = call(path, {"name": "interaction_controller", "arguments": {
                    "operation": "session_goal", "arguments": goal}})
            except NotSent:
                # No Gateway turn: the console applies it (the forwarder checks
                # the Coordinated Stop fence with Gateway before typing).
                return own_goal(Path(path).parent, goal)
            if forwarded.get("isError") is not True and not REFUSED.search(json.dumps(forwarded)):
                own_goal(Path(path).parent, goal, via_gateway=True)
            # A Gateway refusal (Coordinated Stop, arbiter topic) ends the change here.
            return forwarded
        arguments = {"operation": "session_goal", "arguments": goal}
    elif params.get("name") != "interaction_controller" or not isinstance(arguments, dict):
        raise ValueError("Unknown controller tool")
    operation = arguments.get("operation")
    payload = arguments.get("arguments", {})
    if not isinstance(operation, str) or not 1 <= len(operation) <= 64 or not isinstance(payload, dict):
        raise ValueError("Expected a controller operation and arguments")
    data = json.dumps({"operation": operation, "arguments": payload}).encode()
    if len(data) > 16 * 1024:
        raise ValueError("Controller arguments exceed bound")
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(35)
        try:
            connection.connect(str(path))
        except (FileNotFoundError, ConnectionRefusedError) as error:
            raise NotSent from error
        connection.sendall(data + b"\n")
        with connection.makefile("rb") as source:
            result = read_message(source)
    if result is None:
        raise ValueError("Controller reply was not confirmed")
    return result


def serve(path):
    tools = [{"name": "interaction_controller",
              "description": ("Call the current Gateway turn controller. Discover operations with "
                              "capabilities; operation targets lists every owned topic you can ask "
                              "with session_request. Available only while a Gateway turn that grants it is open."),
              "inputSchema": {"type": "object", "required": ["operation"],
                              "properties": {"operation": {"type": "string"},
                                             "arguments": {"type": "object"}}}},
             GOAL_TOOL]
    while (request := read_message(sys.stdin.buffer)) is not None:
        if "id" not in request:
            continue
        method = request.get("method")
        params = request.get("params") or {}
        reply = {"jsonrpc": "2.0", "id": request["id"]}
        try:
            if method == "initialize":
                reply["result"] = {"protocolVersion": params.get("protocolVersion", "2024-11-05"),
                                   "capabilities": {"tools": {}},
                                   "serverInfo": {"name": "gateway", "version": "1.0.0"}}
            elif method == "tools/list":
                reply["result"] = {"tools": tools}
            elif method == "tools/call":
                reply["result"] = call(path, params)
            elif method == "ping":
                reply["result"] = {}
            else:
                reply["error"] = {"code": -32601, "message": "Method unavailable"}
        except NotSent:
            record_out_of_turn(path, params)
            reply["result"] = {"isError": True, "content": [{"type": "text", "text": NO_TURN}]}
        except (OSError, ValueError):
            reply["result"] = {"isError": True, "content": [{"type": "text",
                "text": "Controller outcome unconfirmed. Inspect the retained effect before retrying."}]}
        print(json.dumps(reply), flush=True)


if __name__ == "__main__":
    serve(Path(sys.argv[1]))
