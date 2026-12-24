#!/usr/bin/env python3
"""The closing step of the old engine: its resident Claude consoles and the
native goals still active, once `[engine_flag] old_engine_off` is set.

  old_engine_close.py count PROFILE
      the dry run, and all this tool does by default: counts only. It reads,
      and names no conversation. Nothing is written, stopped or asked of a model.
  old_engine_close.py close PROFILE --consoles N --goals N --record FILE
      closes. N are the numbers `count` gave under `to_close`: any other
      number now, and nothing is touched.

What it closes, only for the conversations the old engine still owns or
owned: each `dm-claude-console-N` (N is a session of the old store) at rest,
and each active native Codex goal, paused through Codex's own server and read
back. It refuses as a whole while the profile does not say
`old_engine_off = true` or a session is busy, and leaves out, by reason, each
console that is not at rest: a turn or its goal unsettled, a draft, a dialog,
work in the background, a person attached, a worker holding it.

What stays: transcripts, the console's state directory and every goal. A
Claude goal lives in its session's transcript: with no console it stops going
on, stays active there, and the handover reads it (adapters/claude/goal-read.py).
`old_engine_off` set back to false makes a console start again with the next
message, on the same session; a goal paused here is resumed by its person.
FILE (0600, never overwritten) keeps what was closed, by session number and
native identity, with no text of any conversation.

A console that belongs to no session of the store (a probe, a qualification)
is counted as `leftover` and never touched.
"""
import argparse
import base64
import contextlib
import fcntl
import importlib.util
import json
import os
import re
import select
import sqlite3
import subprocess
import sys
import time
import tomllib
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
UNIT = re.compile(r"dm-claude-console-(.+)\.service")
AGENT_SECONDS = 600


class Refused(Exception):
    pass


def adapter(name):
    path = HERE.parent / "adapters" / "claude" / f"{name}.py"
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def reading(path):
    db = sqlite3.connect(f"file:{path}?mode=ro", uri=True, timeout=10)
    db.execute("PRAGMA query_only=ON")
    return db


class Host:
    """The consoles of this host (a test gives its own)."""

    def __init__(self):
        self.worker = adapter("console-worker")

    def units(self):
        out = subprocess.run(["systemctl", "--user", "list-units", "--plain", "--no-legend", "--no-pager",
                              "--type=service", "--state=active", "dm-claude-console-*.service"],
                             env=self.worker.systemd_env(), check=True, capture_output=True, text=True, timeout=20).stdout
        found = (UNIT.fullmatch(line.split()[0]) for line in out.splitlines() if line.split())
        return [m.group(1) for m in found if m]

    def state(self, number):
        return self.worker.STATE_ROOT / number

    def idle(self, number, native):
        console = self.worker.Console(number)
        windows = console.tmux("list-windows", "-t", "main", "-F", "#{window_name}", check=False, capture=True)
        if windows.returncode == 0 and windows.stdout.split() == ["forwarder"]:
            # Its Claude has ended: only the reader of its transcript is left.
            return console.attached_clients() == 0
        return self.worker.restart_idle(console, {}, native)

    def stop(self, number):
        """Stops the console; true only when no process of it is left."""
        console = self.worker.Console(number)
        console.stop()
        return console.has_no_resident_writer()


def recent_agents(transcript):
    try:
        return any(time.time() - p.stat().st_mtime <= AGENT_SECONDS
                   for p in (transcript.with_suffix("") / "subagents").glob("agent-*.jsonl"))
    except OSError:
        return True


def claude_goal(state, native):
    """active | paused | none | unknown, by the transcript's own records."""
    goal_read = adapter("goal-read")
    try:
        path = Path((state / "transcript-path").read_text().strip())
        goal = goal_read.goal_of(goal_read.rows_of(path, native), native)
        if goal is None or goal["status"] != "active":
            return "none"
        hold = goal_read.hold_of(state)
        held = goal_read.HOOK.hold_current(hold, goal, str(path)) and hold.get("action") == "pause"
        return "paused" if held else "active"
    except (OSError, ValueError, goal_read.Unreadable):
        return "unknown"


def at_rest(host, number, native):
    """Why the console may not be stopped now, or None."""
    state = host.state(number)
    if any((state / marker).exists() for marker in ("turn-active", "turn-goal", "steers-owed.json")):
        return "turn_unsettled"
    try:
        if recent_agents(Path((state / "transcript-path").read_text().strip())):
            return "agents_working"
    except OSError:
        return "transcript_unknown"
    return None if host.idle(number, native) else "not_idle"


@contextlib.contextmanager
def held(state):
    """The console's own writer lock: no worker starts a turn meanwhile."""
    try:
        with open(state / "writer.lock", "a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            yield True
    except OSError:
        yield False


def survey(profile_path, host, codex_home=None):
    """What there is, by reading. The rows name sessions; only their counts
    leave this program, but for the record of a closing."""
    profile_path = Path(profile_path)
    profile = tomllib.loads(profile_path.read_text())
    flag = profile.get("engine_flag") or {}
    with contextlib.closing(reading(profile_path.parent / profile["db_path"])) as db:
        sessions = {str(i): {"key": f"{chat}:{thread}", "native": native, "busy": bool(busy)}
                    for i, chat, thread, native, busy in
                    db.execute("SELECT id,chat_id,thread_id,codex_thread_id,busy FROM sessions")}
        gateway_goals = db.execute("SELECT COUNT(*) FROM gateway_goals WHERE status='active'").fetchone()[0]
    moved = set()
    if flag.get("store"):
        with contextlib.closing(reading(flag["store"])) as db:
            moved = {key for key, in db.execute("SELECT conversation FROM owners WHERE engine='new'")}
    consoles, leftover = [], 0
    for number in host.units():
        session = sessions.get(number)
        if session is None:
            leftover += 1
            continue
        state = host.state(number)
        try:
            native = (state / "native-session").read_text().strip()
        except OSError:
            native = None
        consoles.append({"session": number, "native": native, "moved": session["key"] in moved,
                         "goal": claude_goal(state, native) if native else "unknown",
                         "held_by": at_rest(host, number, native) if native else "session_unknown"})
    goals = []
    path = Path(codex_home or os.environ.get("CODEX_HOME") or Path.home() / ".codex") / "goals_1.sqlite"
    if path.exists():
        with contextlib.closing(reading(path)) as db:
            active = {t for t, in db.execute("SELECT thread_id FROM thread_goals WHERE status='active'")}
        goals = [{"session": n, "native": s["native"]} for n, s in sessions.items()
                 if s["native"] in active and s["key"] not in moved]
    return {"off": flag.get("old_engine_off") is True, "busy": sum(s["busy"] for s in sessions.values()),
            "consoles": consoles, "goals": goals, "gateway_goals": gateway_goals, "leftover": leftover,
            "codex": profile.get("codex") or {}}


def counts(seen):
    consoles = seen["consoles"]
    free = [c for c in consoles if not c["held_by"]]
    return {"old_engine_off": seen["off"], "busy_sessions": seen["busy"],
            "consoles": {"live": len(consoles), "of_moved_conversations": sum(c["moved"] for c in consoles),
                         "not_at_rest": dict(Counter(c["held_by"] for c in consoles if c["held_by"])),
                         "leftover": seen["leftover"]},
            "claude_goals": dict(Counter(c["goal"] for c in consoles)),
            "active_gateway_goals": seen["gateway_goals"],
            "to_close": {"consoles": len(free), "goals": len(seen["goals"])}}


class Codex:
    """Codex's shared app server, through its `app-server proxy`: a WebSocket
    on the proxy's own pipes, as the Gateway speaks it."""

    def __init__(self, binary):
        self.child = subprocess.Popen([binary, "app-server", "proxy"], stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, bufsize=0)
        self.held, self.asked, self.deadline = b"", 0, time.monotonic() + 20
        key = base64.b64encode(os.urandom(16)).decode()
        self.child.stdin.write((f"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"
                                f"Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n\r\n").encode())
        head = b""
        while not head.endswith(b"\r\n\r\n"):
            head += self.take(1)
        if b" 101 " not in head.split(b"\r\n")[0]:
            raise Refused("Codex refused the connection")
        self.ask("initialize", {"clientInfo": {"name": "old-engine-close", "version": "1"},
                                "capabilities": {"experimentalApi": True}})
        self.send({"method": "initialized", "params": {}})

    def take(self, n):
        while len(self.held) < n:
            left = self.deadline - time.monotonic()
            if left <= 0 or not select.select([self.child.stdout], [], [], left)[0]:
                raise Refused("Codex did not answer")
            got = os.read(self.child.stdout.fileno(), 65536)
            if not got:
                raise Refused("Codex closed the connection")
            self.held += got
        out, self.held = self.held[:n], self.held[n:]
        return out

    def frame(self, opcode, data):
        size = len(data)
        head = bytes([0x80 | opcode]) + (bytes([0x80 | size]) if size < 126 else b"\xfe" + size.to_bytes(2, "big"))
        mask = os.urandom(4)
        self.child.stdin.write(head + mask + bytes(c ^ mask[i % 4] for i, c in enumerate(data)))

    def send(self, value):
        self.frame(1, json.dumps(value).encode())

    def message(self):
        whole = b""
        while True:
            first, size = self.take(2)
            size &= 0x7F
            if size > 125:
                size = int.from_bytes(self.take(2 if size == 126 else 8), "big")
            data, opcode = self.take(size), first & 0x0F
            if opcode == 8:
                raise Refused("Codex closed the connection")
            if opcode == 9:
                self.frame(10, data)
            elif opcode < 3:
                whole += data
                if first & 0x80:
                    return json.loads(whole)

    def ask(self, method, params):
        self.asked += 1
        self.deadline = time.monotonic() + 20
        self.send({"id": self.asked, "method": method, "params": params})
        while True:
            row = self.message()
            if row.get("id") == self.asked and "method" not in row:
                if "error" in row:
                    raise Refused(f"Codex refused {method}")
                return row.get("result") or {}

    def close(self):
        self.child.kill()
        self.child.wait()
        self.child.stdin.close()
        self.child.stdout.close()


def pause_goals(codex, goals):
    """Pauses each goal through Codex's server and reads it back."""
    if not codex.get("shared_app_server"):
        raise Refused("active Codex goals, and no shared app server to pause them through")
    server = Codex(codex.get("binary", "codex"))
    try:
        for goal in goals:
            server.ask("thread/goal/set", {"threadId": goal["native"], "status": "paused", "origin": "user"})
            read = server.ask("thread/goal/get", {"threadId": goal["native"]})
            goal["paused"] = (read.get("goal") or {}).get("status") == "paused"
    finally:
        server.close()


def close(seen, host, consoles, goals, record):
    now = counts(seen)
    if not seen["off"]:
        raise Refused("the profile does not say old_engine_off = true")
    if seen["busy"]:
        raise Refused(f"{seen['busy']} sessions are busy")
    if now["to_close"] != {"consoles": consoles, "goals": goals}:
        raise Refused(f"to_close is now {now['to_close']}: count again")
    fd = os.open(record, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    done = {"at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "goals": seen["goals"], "consoles": []}
    try:
        if seen["goals"]:
            pause_goals(seen["codex"], seen["goals"])
        for console in (c for c in seen["consoles"] if not c["held_by"]):
            with held(host.state(console["session"])) as lock:
                why = at_rest(host, console["session"], console["native"]) if lock else "worker_holds_it"
                closed = not why and host.stop(console["session"])
            done["consoles"].append({**console, "closed": closed, "held_by": why})
    finally:
        with os.fdopen(fd, "w") as out:
            json.dump(done, out, indent=1)
    return {"consoles_closed": sum(c["closed"] for c in done["consoles"]),
            "consoles_left": sum(not c["closed"] for c in done["consoles"]),
            "goals_paused": sum(g.get("paused") is True for g in done["goals"]),
            "goals_unconfirmed": sum(g.get("paused") is not True for g in done["goals"])}


def main(argv, host=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    actions = parser.add_subparsers(dest="action", required=True)
    actions.add_parser("count").add_argument("profile")
    closing = actions.add_parser("close")
    closing.add_argument("profile")
    closing.add_argument("--consoles", type=int, required=True)
    closing.add_argument("--goals", type=int, required=True)
    closing.add_argument("--record", required=True)
    args = parser.parse_args(argv)
    try:
        host = host or Host()
        seen = survey(args.profile, host)
        result = counts(seen) if args.action == "count" else close(seen, host, args.consoles, args.goals, args.record)
    except (Refused, OSError, sqlite3.Error, subprocess.SubprocessError, KeyError, ValueError) as error:
        print(json.dumps({"ok": False, "error": str(error)}))
        return 1
    print(json.dumps({"ok": True, **result}, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
