#!/usr/bin/env python3
"""Read a Claude session's native goal from its local records, read-only.

  goal-read.py --projects CLAUDE_CONFIG_DIR/projects [--consoles CONSOLE_STATE_ROOT]
               [--state SESSION=STATE_DIR ...] [--transcript SESSION=FILE ...]
               [--earlier] SESSION...

Claude Code keeps a native /goal in the session transcript: every change is
a goal_status attachment on the main thread. A sentinel row with met=false
sets the goal; an unmet evaluation keeps it active; met=true (a completed
goal, or a sentinel for /goal clear) or failed ends it. The session's own
hold (own-goal.json in the console state directory, written by
human-waiting-hook.py) marks the active goal paused; whether a hold still
applies is the hook's own rule (hold_current), so the hook and this read never
disagree. The console state directory is the one under the console root
(default ~/.local/state/dm-claude-console) whose native-session names the
session, or the one given with --state. An active goal whose console state
directory cannot be located is unknown: its pause cannot be ruled out.

The output is the continuity read for 'continuity export --native-goals' and
'continuity verify --destination-goals', by session:
  {"SESSION": {"goal": null}}            the transcript positively shows no goal
  {"SESSION": {"goal": {"status": ...}}} active | paused | complete | failed | cleared
A session can have several transcripts there, one in each directory it went
through: --transcript names the one to read, which whoever asks has compared
with the others. It has to be one of them, and is checked like any.
--earlier: the sessions are not the last one of their conversation, so no
console has them any more: a goal with no end is `active`, paused or not.
A session whose transcript is missing, ambiguous, not fully readable or not
attributed to it is left out and named on stderr (exit 1): unknown, never
"no goal". Nothing is written, no turn is started, no hook is run.
"""
import importlib.util
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
HOLD = "own-goal.json"
CONSOLES = Path.home() / ".local/state/dm-claude-console"


def _hook():
    spec = importlib.util.spec_from_file_location("human_waiting_hook", HERE / "human-waiting-hook.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


HOOK = _hook()


class Unreadable(Exception):
    pass


def transcript_of(projects, session, chosen=None):
    found = sorted(Path(projects).glob(f"*/{session}.jsonl"))
    if chosen is not None:
        if Path(chosen) not in found:
            raise Unreadable("the transcript named is not one of the session under these projects")
        return Path(chosen)
    if len(found) != 1:
        raise Unreadable(f"{len(found)} transcripts for the session")
    return found[0]


def rows_of(path, session):
    data = path.read_bytes()
    if data and not data.endswith(b"\n"):
        raise Unreadable("the transcript ends in a partial line")
    rows, own = [], False
    for number, line in enumerate(data.splitlines(), 1):
        if not line.strip():
            continue
        try:
            row = json.loads(line)
        except ValueError:
            raise Unreadable(f"line {number} is not JSON") from None
        if not isinstance(row, dict):
            raise Unreadable(f"line {number} is not a record")
        own = own or row.get("sessionId") == session
        rows.append(row)
    if not own:
        raise Unreadable("no record of the session in its transcript")
    return rows


def goal_of(rows, session):
    goal = None
    for row in rows:
        status = row.get("attachment")
        if (row.get("type") != "attachment" or row.get("isSidechain")
                or row.get("sessionId") not in (None, session)
                or not isinstance(status, dict) or status.get("type") != "goal_status"):
            continue
        condition = status.get("condition")
        if not isinstance(condition, str):
            raise Unreadable("a goal status without its condition")
        if status.get("failed"):
            state = "failed"
        elif status.get("met") is True:
            state = "cleared" if status.get("sentinel") is True else "complete"
        elif status.get("met") is False:
            state = "active"
        else:
            raise Unreadable("a goal status without its outcome")
        new = (state == "active" and (status.get("sentinel") is True or goal is None
                                      or goal["status"] != "active" or goal["objective"] != condition))
        if new:
            goal = {"status": "active", "objective": condition, "id": row.get("uuid"),
                    "tokensUsed": None, "timeUsedSeconds": None, "iterations": None}
        elif goal is None:
            goal = {"status": state, "objective": condition, "id": row.get("uuid"),
                    "tokensUsed": None, "timeUsedSeconds": None, "iterations": None}
        goal["status"] = state
        goal["objective"] = condition
        if isinstance(status.get("tokens"), int):
            goal["tokensUsed"] = status["tokens"]
        if isinstance(status.get("durationMs"), int):
            goal["timeUsedSeconds"] = status["durationMs"] // 1000
        if isinstance(status.get("iterations"), int):
            goal["iterations"] = status["iterations"]
    if goal is None:
        return None
    goal["tokenBudget"] = None  # A Claude goal has no token budget.
    goal["source"] = "claude-transcript"
    return goal


def console_state(session, consoles):
    """The console state directory whose native-session names this session."""
    try:
        found = [d for d in sorted(Path(consoles).iterdir())
                 if (d / "native-session").is_file()
                 and (d / "native-session").read_text().strip() == session]
    except OSError as error:
        raise Unreadable(f"console states unreadable: {error}") from None
    if len(found) > 1:
        raise Unreadable(f"{len(found)} consoles name the session")
    return found[0] if found else None


def checked_state(state_dir, session):
    """An explicit console state directory, only if it is this session's: it
    exists and its native-session names the session. A wrong directory would
    make a missing hold look like no pause."""
    state = Path(state_dir)
    try:
        named = (state / "native-session").read_text().strip()
    except OSError as error:
        raise Unreadable(f"console state {state} unreadable: {error}") from None
    if named != session:
        raise Unreadable(f"console state {state} belongs to another session")
    return state


def hold_of(state_dir):
    """The hold file as written, read only: never removed or rewritten here."""
    path = Path(state_dir) / HOLD
    try:
        return json.loads(path.read_text())
    except FileNotFoundError:
        return None
    except (OSError, ValueError) as error:
        raise Unreadable(f"own goal hold unreadable: {error}") from None


def read(projects, session, state_dir=None, consoles=CONSOLES, chosen=None, earlier=False):
    path = transcript_of(projects, session, chosen)
    goal = goal_of(rows_of(path, session), session)
    if goal is not None and goal["status"] == "active" and not earlier:
        if state_dir is not None:
            state_dir = checked_state(state_dir, session)
        else:
            state_dir = console_state(session, consoles)
        if state_dir is None:
            raise Unreadable("active goal: its console state directory was not located, so a pause cannot be ruled out")
        hold = hold_of(state_dir)
        if HOOK.hold_current(hold, goal, str(path)) and hold.get("action") == "pause":
            goal["status"] = "paused"
    return {"goal": goal}


def main(argv):
    projects, states, chosen, sessions, consoles, earlier = None, {}, {}, [], CONSOLES, False
    args = iter(argv)
    for arg in args:
        if arg == "--projects":
            projects = next(args)
        elif arg == "--consoles":
            consoles = next(args)
        elif arg == "--earlier":
            earlier = True
        elif arg == "--state":
            session, _, directory = next(args).partition("=")
            states[session] = directory
        elif arg == "--transcript":
            session, _, path = next(args).partition("=")
            chosen[session] = path
        else:
            sessions.append(arg)
    if projects is None or not sessions:
        print(__doc__, file=sys.stderr)
        return 2
    reads, failed = {}, {}
    for session in sessions:
        try:
            reads[session] = read(projects, session, states.get(session), consoles, chosen.get(session), earlier)
        except (Unreadable, OSError) as error:
            failed[session] = str(error)
    json.dump(reads, sys.stdout, sort_keys=True)
    print()
    for session, reason in failed.items():
        print(f"unknown {session}: {reason}", file=sys.stderr)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
