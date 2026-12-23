#!/usr/bin/env python3
"""Gateway turns on a persistent interactive Claude Code console per topic.

The console runs in a tmux server owned by its own systemd user unit, so it
survives the end of a Gateway turn and Gateway restarts: background agents,
goals and queued corrections keep running natively. Each Gateway turn pastes
its input into the console, follows the native transcript for acceptance,
progress and the final answer, and reports the usual worker outcome.
"""
import fcntl
from datetime import datetime, timedelta, timezone
from uuid import NAMESPACE_URL, uuid5
import hashlib
import importlib.util
import base64
import json
import os
import re
import select
import shlex
import signal
import socket
import sqlite3
import stat
import subprocess
import sys
import time
import traceback
from pathlib import Path

def _load_sibling(name, filename=None):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(filename or name + ".py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


cmw = _load_sibling("code_mode_worker", "code-mode-worker.py")
account_pool = _load_sibling("claude_account_pool", "account-pool.py")
forwarder = _load_sibling("console_forwarder", "console-forwarder.py")
goal_guard = _load_sibling("human_waiting_hook", "human-waiting-hook.py")

SCHEMA = cmw.SCHEMA
STATE_ROOT = Path.home() / ".local/state/dm-claude-console"
WORKING_MARKERS = ("esc to interrupt", "esc to cancel")
# SGR sequences and the other escapes tmux capture-pane -e can print.
ANSI_SGR = re.compile(r"\x1b\[([0-9;:]*)m")
ANSI_OTHER = re.compile(r"\x1b(?:\[[0-9;:?]*[A-Za-z]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[()][A-Za-z0-9])")


def sgr_faint(parameters, faint):
    """Whether text after one SGR sequence is faint.

    Only a standalone 2 turns faint on; 0, an empty sequence and 22 turn it
    off. The operands of an extended colour (38, 48 or 58 followed by 5;n or
    2;r;g;b, with ; or : separators) are skipped, so the 2 in "38;2;r;g;b" or
    "38;5;2" is a colour, never faint.
    """
    if parameters == "":
        return False
    codes = parameters.split(";")
    index = 0
    while index < len(codes):
        code = codes[index]
        if ":" in code:
            # Colon form keeps its operands inside one parameter: 38:2::r:g:b.
            index += 1
            continue
        if code in ("38", "48", "58"):
            mode = codes[index + 1] if index + 1 < len(codes) else ""
            index += 3 if mode == "5" else 6 if mode == "2" else 2
            continue
        if code == "2":
            faint = True
        elif code in ("", "0", "22"):
            faint = False
        index += 1
    return faint


def faint_free(line):
    """The line without its faint (SGR 2) spans and without escapes."""
    kept, faint, position = [], False, 0
    for found in ANSI_SGR.finditer(line):
        if not faint:
            kept.append(line[position:found.start()])
        faint = sgr_faint(found.group(1), faint)
        position = found.end()
    if not faint:
        kept.append(line[position:])
    return ANSI_OTHER.sub("", "".join(kept))


def visible_screen(raw):
    """The screen as plain text, without the composer's prompt suggestion.

    Claude Code shows a predicted next prompt as faint text after "❯" in an
    empty composer (#Refactor, 2026-12-09 05:01-05:03Z: "❯ seguí con Emma y
    los chicos"). A plain capture shows it as a typed draft, so an idle
    console paused on its quota countdown refused every seat transfer with
    console_writer_busy. Only the composer line drops faint text; spinner and
    footer hints keep theirs.
    """
    lines = []
    for line in raw.splitlines():
        plain = ANSI_OTHER.sub("", ANSI_SGR.sub("", line))
        if plain.lstrip().startswith("❯"):
            plain = faint_free(line)
        lines.append(plain)
    return "\n".join(lines) + ("\n" if raw.endswith("\n") else "")
# Claude's active spinner: a glyph, a verb and an ellipsis ("✻ Thinking…").
# A finished turn reads "✻ Worked for 3m", without the ellipsis.
SPINNER_LINE = re.compile(r"[·✢✳✶✻✽*]\s+\S[^…]*…")
# A tool call still in progress under its notice ("⎿  Running…").
RUNNING_TOOL = re.compile(r"⎿\s+running…")
# Footer counts of work that outlives a turn ("2 background tasks", "1 shell").
STEER_LIMIT = 32
QUOTA_WINDOWS = ("five_hour", "seven_day", "seven_day_opus", "seven_day_sonnet")
# The refusal names a clock time, and a weekly reset more than a day away
# also names its date: "resets Dec 7, 1am (UTC)".
QUOTA_RESET = r"resets (?:([A-Z][a-z]{2}) ([1-9]|[12][0-9]|3[01]), )?(1[0-2]|[1-9])(?::([0-5][0-9]))?(am|pm) \(UTC\)"
QUOTA_TEXT = re.compile(r"^You've hit your (5-hour|weekly) limit · " + QUOTA_RESET + "$")
MONTHS = ("Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec")
# The same historical context the SDK worker gives a quota continuation.
QUOTA_BOUNDARY_CONTEXT = ("Gateway resume context. An earlier input ended at a quota boundary. It remains "
                          "historical context. Follow the current input and do not repeat prior operations "
                          "based solely on that earlier input.")
AGENT_FILE = re.compile(r"agent-([0-9a-z]{6,64})\.jsonl")
MAX_RESUMED_AGENTS = 8
GOAL_CLEAR = {"clear", "stop", "off", "reset", "none", "cancel"}
QUOTA_NOTICE = re.compile(r"You've hit your (5-hour|weekly) limit · " + QUOTA_RESET)


def quota_text_reset(match, observed):
    """(window, reset or None) of a matched refusal text seen at `observed` (UTC seconds).

    A clock time alone resolves to its next occurrence for the five-hour
    window; a weekly reset needs its date unless the time is still ahead today.
    """
    period, month, day, hour, minute, meridiem = match.groups()
    window = "seven_day" if period == "weekly" else "five_hour"
    clock = timedelta(hours=int(hour) % 12 + (12 if meridiem == "pm" else 0), minutes=int(minute or 0))
    seen = datetime.fromtimestamp(observed, timezone.utc)
    if month is not None:
        if month not in MONTHS:
            return window, None
        for year in (seen.year, seen.year + 1):
            try:
                reset = datetime(year, MONTHS.index(month) + 1, int(day), tzinfo=timezone.utc) + clock
            except ValueError:
                return window, None
            if reset > seen:
                return window, int(reset.timestamp())
        return window, None
    reset = datetime(seen.year, seen.month, seen.day, tzinfo=timezone.utc) + clock
    if reset <= seen:
        # A past clock time alone cannot establish the date of a weekly reset.
        if window == "seven_day":
            return window, None
        reset += timedelta(days=1)
    return window, int(reset.timestamp())
USAGE_PHASES = ("completed", "interrupted", "uncertain", "subscription_limited")
USAGE_FIELDS = (("inputTokens", "input_tokens"), ("outputTokens", "output_tokens"),
                ("cacheReadInputTokens", "cache_read_input_tokens"),
                ("cacheCreationInputTokens", "cache_creation_input_tokens"))
TERMINAL_DIALOG_TOOLS = ("AskUserQuestion", "EnterPlanMode", "ExitPlanMode")
# Claude Code's built-in claude.ai Artifact tools publish on Anthropic's hosting;
# a daimon publishes results from its own home (daimon-home), never there.
CLAUDE_AI_PUBLICATION_TOOLS = ("Artifact", "ArtifactData", "ArtifactComments", "ArtifactCheck")
FULL_REPLY_NAME = "respuesta-completa.md"
REPLY_FIELDS_LIMIT = 480 * 1024
COMPLETE_TEXT_LIMIT = 256 * 1024
REPLY_LIMIT = 65000
PROGRESS_INTERVAL_SECONDS = 600
# A Gateway turn on a living console closes after this long; a native goal
# continues and its later replies reach the topic through the forwarder.
TURN_DEADLINE_SECONDS = 6 * 3600
# Corrections arriving this close to the deadline stay in Gateway unsent, so
# none is pasted that the turn could not confirm before it closes.
DEADLINE_STEER_CUTOFF_SECONDS = 15 * 60
# At the deadline the turn waits this long at most for pasted corrections to
# be accepted and for a native Stop receipt after them.
DEADLINE_GRACE_SECONDS = 10 * 60
PASTE_DRAFT_TIMEOUT = 5
# Enter is confirmed only when the paste visibly left the composer. A freshly
# (re)started console can drop the first Enter while it is still settling; the
# paste then stayed in the prompt unsent (2026-12-08). Enter is retried only
# while the paste is still there, so it can never submit the same text twice.
PASTE_SUBMIT_ATTEMPTS = 3
PASTE_SUBMIT_WAIT = 2.0
PASTED_LABEL = "[Pasted text"
# A composer still holding an earlier draft (an unsent paste or typed text) is
# emptied before a new paste: pasting after it either submitted the stale draft
# with the new input or never confirmed the paste, and every retry failed the
# same way (Eko topic 68627, 2026-12-10: console_draft_unconfirmed x3).
CLEAR_DRAFT_TIMEOUT = 12
CLEAR_DRAFT_CANCEL_DELAY = 1.5
CLEAR_DRAFT_CANCEL_INTERVAL = 5
CLEARED_DRAFTS = "cleared-drafts.jsonl"
NATIVE_ACCEPTANCE_TIMEOUT = 20
# A submitted correction the transcript still does not show this long after Claude
# finished and went idle is unconfirmed: the turn ends without it.
CORRECTION_ARRIVAL_SECONDS = 15


SUBSCRIPTION_TYPES = ("pro", "max", "team", "enterprise")
SEAT_PROXY_PLACEHOLDER = "seat-proxy-placeholder-not-a-credential"


def seat_proxy_environment(profile):
    """Variables that send a seat-proxied console's API requests to the shared pool's proxy."""
    seat = profile.get("seatProxy")
    if not seat:
        return {}
    return {"ANTHROPIC_UNIX_SOCKET": seat["socket"], "ANTHROPIC_BASE_URL": "http://localhost",
            "CLAUDE_CODE_OAUTH_TOKEN": SEAT_PROXY_PLACEHOLDER,
            "CLAUDE_CODE_SUBSCRIPTION_TYPE": seat["subscriptionType"]}


def declare_turn_origin(profile, native, text, human):
    """Tell the seat proxy who started this typed turn, from Gateway's humanOriginal marker.

    The pool breaker counts a typed turn as human only when it was declared so.
    Only the session, the text's hash and the origin cross the body channel.
    Best effort: an undeclared turn counts as automatic, never as human.
    """
    seat = profile.get("seatProxy")
    if not seat or not isinstance(text, str) or not cmw.canonical_uuid(native):
        return False
    body = json.dumps({"session": native, "textSha256": account_pool.turn_digest(text),
                       "origin": "human" if human else "automatic"}).encode()
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as channel:
            channel.settimeout(3)
            channel.connect(seat["socket"])
            channel.sendall(b"POST /daimon/turn-origin HTTP/1.1\r\nHost: localhost\r\n"
                            b"Content-Type: application/json\r\nConnection: close\r\n"
                            b"Content-Length: %d\r\n\r\n" % len(body) + body)
            return channel.recv(64).startswith(b"HTTP/1.1 204")
    except OSError:
        return False


def load_profile(path):
    raw = cmw.private_bytes(path)
    profile = json.loads(raw)
    # A seat-proxied body names no account: the shared pool's seat proxy chooses
    # the seat, and the body's own configuration directory keeps its sessions.
    proxied = isinstance(profile, dict) and "seatProxy" in profile
    required = {"binary", "home", "workspace", "topicId", "model", "body"} | (
        {"seatProxy", "configurationDirectory"} if proxied else {"subscriptionEmail"})
    optional = {"configurationDirectory", "accountPoolFile", "sharedDmk", "effort", "codeMode", "forward",
                "sharedSkillsDirectory", "matrixFoundation", "matrixMessaging", "matrixStatusCommand",
                "aggressiveSteer", "aggressiveSteerVoice", "workspaceLease", "strictMcpConfig", "mcpServers",
                "separateSeat", "humanWaitingDirectory"}
    if not isinstance(profile, dict):
        raise ValueError("Invalid console profile")
    missing, unknown = required - profile.keys(), profile.keys() - required - optional
    if missing or unknown:
        # Name the keys: a body that tried bodyGuidanceFile (an ACP worker key)
        # only saw "Invalid console profile" (Eko, 2026-12-12). See
        # docs/interaction.md "Where a body's identity goes on Claude".
        raise ValueError("Invalid console profile"
                         + (f"; missing: {', '.join(sorted(missing))}" if missing else "")
                         + (f"; unknown: {', '.join(sorted(unknown))}" if unknown else ""))
    if proxied:
        seat = profile["seatProxy"]
        if (not isinstance(seat, dict) or set(seat) != {"socket", "subscriptionType"}
                or not isinstance(seat["socket"], str) or not os.path.isabs(seat["socket"])
                or seat["subscriptionType"] not in SUBSCRIPTION_TYPES
                or "subscriptionEmail" in profile or "accountPoolFile" in profile
                or not os.path.isabs(profile["configurationDirectory"])):
            raise ValueError("Invalid seat proxy selection")
    if "strictMcpConfig" in profile and not isinstance(profile["strictMcpConfig"], bool):
        raise ValueError("Console strict MCP selection must be true or false")
    if "mcpServers" in profile:
        validate_extra_servers(profile["mcpServers"])
    profile["topicId"] = cmw.topic_key(profile["topicId"])
    for key in ("binary", "home", "workspace"):
        if not os.path.isabs(profile[key]):
            raise ValueError("Console profile paths must be absolute")
    if "accountPoolFile" in profile and not os.path.isabs(profile["accountPoolFile"]):
        raise ValueError("Console subscription pool must be absolute")
    if "humanWaitingDirectory" in profile and not (isinstance(profile["humanWaitingDirectory"], str)
                                                   and os.path.isabs(profile["humanWaitingDirectory"])):
        raise ValueError("Console human-waiting directory must be absolute")
    if "workspaceLease" in profile and not isinstance(profile["workspaceLease"], bool):
        raise ValueError("Console workspace lease must be true or false")
    if "codeMode" in profile and not isinstance(profile["codeMode"], bool):
        raise ValueError("Console Code Mode must be true or false")
    return profile, hashlib.sha256(b"claude-console/v1\n" + raw).hexdigest()


def code_mode_requested(profile):
    """Code Mode is the console default; a profile opts out with "codeMode": false.

    Claude fixes a session's tool mode when the session starts: a session
    started with ordinary tools keeps them when resumed with Code Mode on."""
    return profile.get("codeMode", True) is True


def session_code_mode(profile, transcript, native):
    """The tool mode to start the console with for this native session.

    Claude fixes a session's tool mode when the session starts. A session
    started in Code Mode cannot be resumed with Code Mode off: Claude exits at
    once ("This session was started in Code Mode ... so it can't be
    resumed"), which left a console failing every start (Refactor,
    2026-12-09). Such a session keeps Code Mode; ordinary tools take effect
    with the next fresh native session (a continuity seed). A session started
    with ordinary tools already keeps them when Code Mode is requested."""
    if code_mode_requested(profile):
        return True
    try:
        return Path(transcript).is_file() and native_code_mode(transcript, native) == "code_mode"
    except (OSError, ValueError):
        return False


def workspace_lease_requested(profile):
    """The shared-workspace lease is the default; "workspaceLease": false opts out.

    A topic alone in its checkout never waits, so the default only queues
    consoles that share one working tree."""
    return profile.get("workspaceLease", True) is True


# Names the console derives from dedicated profile fields; extra servers cannot
# shadow them.
RESERVED_SERVERS = frozenset({"hmk", "matrix_foundation", "matrix_chat", "matrix", "gateway"})
SERVER_NAME = re.compile(r"[A-Za-z][A-Za-z0-9_-]{0,63}")


def validate_extra_servers(servers):
    """Owner-selected additional MCP servers, e.g. those of the Codex profile
    this console replaces. Stdio commands are absolute; remote ones https."""
    if not isinstance(servers, dict) or len(servers) > 16:
        raise ValueError("Invalid console MCP servers")
    for name, server in servers.items():
        if not isinstance(name, str) or not SERVER_NAME.fullmatch(name) or name in RESERVED_SERVERS:
            raise ValueError("Invalid console MCP server name")
        if not isinstance(server, dict):
            raise ValueError("Invalid console MCP server")
        kind = server.get("type", "stdio")
        if kind == "stdio":
            args, env = server.get("args", []), server.get("env", {})
            if (not server.keys() <= {"type", "command", "args", "env"}
                    or not isinstance(server.get("command"), str) or not os.path.isabs(server["command"])
                    or not isinstance(args, list) or not all(isinstance(a, str) for a in args)
                    or not isinstance(env, dict)
                    or not all(isinstance(k, str) and isinstance(v, str) for k, v in env.items())):
                raise ValueError("Invalid console stdio MCP server")
        elif kind in ("http", "sse"):
            if (not server.keys() <= {"type", "url"} or not isinstance(server.get("url"), str)
                    or not server["url"].startswith("https://")):
                raise ValueError("Invalid console remote MCP server")
        else:
            raise ValueError("Invalid console MCP server type")


class Bridge:
    """Gateway controller over the console's MCP socket; never swallows other frames."""

    def __init__(self, listener, coordinates, native, inbox):
        self.listener = listener
        self.coordinates = coordinates
        self.native = native
        self.inbox = inbox
        self.call_id = 0

    def serve(self):
        connection, _ = self.listener.accept()
        with connection:
            connection.settimeout(2)
            with connection.makefile("rb") as source:
                raw = source.readline(16385)
            try:
                message = json.loads(raw)
            except ValueError:
                return
            if (not isinstance(message, dict) or set(message) != {"operation", "arguments"}
                    or not isinstance(message["operation"], str) or not isinstance(message["arguments"], dict)):
                return
            self.call_id += 1
            cmw.send(self.coordinates, "controller_call", nativeSessionId=self.native,
                     callId=self.call_id, **message)
            deadline = time.monotonic() + 60
            reply = None
            while time.monotonic() < deadline:
                frame = cmw.frame(max(.1, deadline - time.monotonic()))
                if frame.get("type") == "controller_reply" and frame.get("callId") == self.call_id:
                    reply = frame
                    break
                self.inbox.append(frame)
            if reply is None:
                result = {"isError": True, "content": [{"type": "text", "text": "Controller result unconfirmed."}]}
            else:
                result = {"isError": not reply.get("success"),
                          "content": [{"type": "text", "text": str(reply.get("text", ""))}]}
            try:
                connection.sendall(json.dumps(result, ensure_ascii=False).encode() + b"\n")
            except OSError:
                pass


def systemd_env():
    uid = os.getuid()
    return dict(os.environ, XDG_RUNTIME_DIR=f"/run/user/{uid}",
                DBUS_SESSION_BUS_ADDRESS=f"unix:path=/run/user/{uid}/bus")


# Claude Code's account-owner dialog (2.1.346), recognised by its literal
# text only so the turn fails at once instead of after the 60 s start wait.
# Nothing is ever pressed in it: the pool runs a resumed session on its
# owner's slot, so a console that still meets the dialog is one the pool
# could not place (owner outside the pool, owner unknown, move not allowed).
OWNER_TITLE = "This session belongs to another account"
OWNER_CONFIRM_TITLE = re.compile(r"Copy this session to \S+@\S+ \(.+\)\?")
OWNER_FOOTERS = ("enter to confirm · esc to exit", "enter to confirm · esc to cancel")
# The dialog is the last thing on screen: its title within these last lines.
OWNER_TAIL_LINES = 10


class OwnerDialog(ValueError):
    """The account-owner dialog holds the console; nothing was chosen in it."""

    def __init__(self):
        super().__init__("Console account owner dialog")


def owner_dialog(screen):
    """Whether Claude Code's account-owner dialog is the last thing on SCREEN.

    Its title must be among the last lines, the last line its own footer and
    no live prompt below the title: the same words earlier in a conversation
    (above a prompt, or anywhere but at the very end) are history."""
    lines = [line.strip() for line in screen.splitlines() if line.strip()]
    if not lines or lines[-1] not in OWNER_FOOTERS:
        return False
    tail = lines[-OWNER_TAIL_LINES:]
    heads = [index for index, line in enumerate(tail) if line == OWNER_TITLE or OWNER_CONFIRM_TITLE.fullmatch(line)]
    if not heads:
        return False
    return not any("shift+tab" in line or "for shortcuts" in line for line in tail[heads[-1] + 1:])


CGROUP_ROOT = Path("/sys/fs/cgroup")


def unit_ended(name):
    """Positive evidence that a console's systemd unit and every process in it
    ended: systemd answers, the unit is inactive, failed or not loaded, and
    its cgroup (the tmux server and Claude under it) holds no process. No
    answer, an active or deactivating unit, or a populated cgroup is False."""
    try:
        shown = subprocess.run(["systemctl", "--user", "show", name, "-p", "LoadState", "-p", "ActiveState",
                                "-p", "ControlGroup"], env=systemd_env(), capture_output=True, text=True, timeout=10)
    except (OSError, subprocess.SubprocessError):
        return False
    props = dict(line.split("=", 1) for line in shown.stdout.splitlines() if "=" in line)
    if shown.returncode != 0 or not {"LoadState", "ActiveState", "ControlGroup"} <= props.keys():
        return False
    if props["LoadState"] != "not-found" and props["ActiveState"] not in ("inactive", "failed"):
        return False
    if not props["ControlGroup"]:
        # systemd keeps a unit's cgroup while any process of it is left.
        return True
    try:
        events = (CGROUP_ROOT / props["ControlGroup"].lstrip("/") / "cgroup.events").read_text()
    except OSError:
        return False
    return "populated 0" in events.splitlines()


def native_processes(native):
    """Whether a process of this user runs Claude on NATIVE (True), none does
    (False: pgrep scanned the process table and matched nothing), or it is
    unknown (None)."""
    try:
        found = subprocess.run(["pgrep", "-u", str(os.getuid()), "-f", "--", f"(--resume|--session-id) {native}"],
                               capture_output=True, text=True, timeout=10)
    except (OSError, subprocess.SubprocessError):
        return None
    return {0: True, 1: False}.get(found.returncode)


def writer_ended(console, native=None):
    """Positive evidence that no writer of the console (or of NATIVE) is left:
    tmux does not answer (an answer is a live server), systemd shows the unit
    ended with no process left in its cgroup (`unit_ended`) and, with NATIVE,
    no process of this user runs Claude on that session (which also covers a
    console started outside its unit). Silence alone proves nothing."""
    if console.server_alive() or console.server_pid() is not None:
        return False
    if not unit_ended(console.name):
        return False
    return native is None or native_processes(native) is False


class WriterNotObserved(Exception):
    """History would move while a writer of it may still run."""


def relocate_history(console, configs, source, workspace, native):
    """The one way a console worker moves a session's history to another
    directory (a settled workspace move, or a turn that carries one).

    Its guard runs inside cmw.relocate_everywhere, immediately before each
    effective rename: the console's writer must be observed gone
    (`writer_ended`), whether or not tmux answers; callers that proved the
    console idle stop it first (`observed_stop`). Otherwise WriterNotObserved
    is raised before that copy moves, so the move is refused with
    `console_stop_unconfirmed` and tried again at the next delivery. A copy
    already moved, missing or kept for a conflict needs no proof."""
    def guard():
        if not writer_ended(console, native):
            raise WriterNotObserved()
    return cmw.relocate_everywhere(configs, source, workspace, native, guard=guard)


def observed_stop(console, native=None):
    """Stop a console and whether its end was observed, by positive evidence
    only. A surviving writer would keep appending to a transcript that has
    moved, so a workspace move, a seat proxy adoption and a slot move move
    nothing without it.

    Observed is `writer_ended`; silence alone proves nothing."""
    console.stop()
    return writer_ended(console, native)


class Console:
    """One tmux server per topic, inside its own systemd user unit."""

    def __init__(self, topic):
        if not re.fullmatch(r"[A-Za-z0-9_-]{1,64}", str(topic)):
            raise ValueError("Invalid console topic")
        self.name = f"dm-claude-console-{topic}"
        # tmux -L <name> resolves to this socket; the start wait observes the same path.
        self.socket = Path(f"/tmp/tmux-{os.getuid()}") / self.name
        self.state = STATE_ROOT / str(topic)
        self.state.mkdir(parents=True, exist_ok=True, mode=0o700)

    def tmux(self, *args, check=True, capture=False):
        return subprocess.run(["/usr/bin/tmux", "-N", "-S", str(self.socket), *args], check=check,
                              capture_output=capture, text=True, timeout=10)

    def server_alive(self):
        return self.tmux("has-session", "-t", "main", check=False, capture=True).returncode == 0


    def screen(self):
        # With -e the faint prompt suggestion Claude Code shows in an empty
        # composer can be told apart from text someone typed (visible_screen).
        out = self.tmux("capture-pane", "-p", "-e", "-t", "main", check=False, capture=True)
        return visible_screen(out.stdout) if out.returncode == 0 else ""

    def working(self):
        # Only the live region counts: scrollback keeps old "esc to cancel"
        # notices after a countdown was cancelled (2026-12-09).
        return live_working(self.screen())

    def attached_clients(self):
        """How many tmux clients (a person at a terminal) view the console;
        None when tmux cannot tell, which callers treat as attached."""
        out = self.tmux("list-clients", "-t", "main", "-F", "#{client_name}", check=False, capture=True)
        return len([line for line in out.stdout.splitlines() if line.strip()]) if out.returncode == 0 else None

    def session_file(self):
        return self.state / "native-session"

    def server_pid(self):
        result = self.tmux("display-message", "-p", "#{pid}", check=False, capture=True)
        value = result.stdout.strip()
        return int(value) if result.returncode == 0 and value.isdecimal() else None

    def owned_server(self):
        pid = self.server_pid()
        unit = subprocess.run(["systemctl", "--user", "show", self.name,
                               "-p", "MainPID", "-p", "ActiveState"],
                              env=systemd_env(), capture_output=True, text=True, timeout=10)
        return pid is not None and unit.returncode == 0 and {
            "ActiveState=active", f"MainPID={pid}",
        }.issubset(unit.stdout.splitlines())

    def ensure_socket_directory(self):
        """tmux -S never creates the socket's parent, so a body where no tmux
        had ever run as this user could not start its first console
        (2026-12-10). Create it private, as tmux itself would, and refuse one
        that is not this user's private directory."""
        parent = self.socket.parent
        try:
            parent.mkdir(mode=0o700)
        except FileExistsError:
            pass
        info = parent.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise ValueError("Console socket directory is not private to this worker")

    def clear_stale_socket(self):
        self.ensure_socket_directory()
        try:
            original = self.socket.lstat()
        except FileNotFoundError:
            return
        if not stat.S_ISSOCK(original.st_mode) or original.st_uid != os.getuid():
            raise ValueError("Console socket is not owned by this worker")
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as probe:
            probe.settimeout(1)
            try:
                probe.connect(str(self.socket))
            except FileNotFoundError:
                return
            except ConnectionRefusedError:
                current = self.socket.lstat()
                if (current.st_dev, current.st_ino) == (original.st_dev, original.st_ino):
                    self.socket.unlink()
                    return
        raise ValueError("Console socket is still served or changed during startup")

    def command(self, text):
        # Claude classifies a single large terminal write as pasted text even
        # without bracketed-paste markers. Keep each read below that boundary.
        for start in range(0, len(text), 40):
            self.tmux("send-keys", "-l", "-t", "main", "--", text[start:start + 40])
            if len(text) > 40:
                time.sleep(.07)
        self.key("Enter")

    def launched_system_options(self):
        """Live readback of the running Claude process's system prompt
        options, read from its argv: the pane's shell runs it through
        `env -i`, which execs Claude. None when the process is unreadable."""
        result = self.tmux("display-message", "-p", "-t", "main", "#{pane_pid}", check=False, capture=True)
        shell = result.stdout.strip()
        if result.returncode != 0 or not shell.isdecimal():
            return None
        for entry in os.listdir("/proc"):
            if not entry.isdigit():
                continue
            try:
                if _proc_stat(int(entry))[0] != int(shell):
                    continue
                argv = [part.decode() for part in Path(f"/proc/{entry}/cmdline").read_bytes().split(b"\0")[:-1]]
            except (OSError, ValueError, IndexError, UnicodeDecodeError):
                continue
            return system_options_in(argv)
        return None

    def running_session(self):
        try:
            return self.session_file().read_text().strip() if self.server_alive() else None
        except FileNotFoundError:
            return None

    def unit_status(self):
        return subprocess.run(["systemctl", "--user", "is-active", self.name],
                              env=systemd_env(), capture_output=True, text=True, timeout=10)

    def has_no_resident_writer(self):
        unit = self.unit_status()
        return (unit.returncode in (3, 4) and unit.stdout.strip() == "inactive"
                and self.server_pid() is None and not (self.state / "turn-active").exists())


    def stop(self):
        subprocess.run(["systemctl", "--user", "stop", self.name], env=systemd_env(),
                       capture_output=True, timeout=20)

    def stop_observed(self, native=None):
        return observed_stop(self, native)


    def start(self, command, workspace, env):
        if self.server_pid() is not None and not self.owned_server():
            raise ValueError("Console server is outside its systemd unit")
        self.stop()
        self.clear_stale_socket()
        subprocess.run(["systemctl", "--user", "reset-failed", self.name], env=systemd_env(),
                       capture_output=True, timeout=10)
        subprocess.run(["systemd-run", "--user", f"--unit={self.name}", "--collect",
                        "-p", "KillMode=control-group", "/usr/bin/tmux", "-D", "-S", str(self.socket)],
                       env=systemd_env(), check=True, capture_output=True, timeout=20)
        deadline = time.monotonic() + 10
        while not self.owned_server():
            if time.monotonic() > deadline:
                raise ValueError("Console unit did not start its tmux server")
            time.sleep(.2)
        inner = " ".join(shlex.quote(part) for part in
                         ["/usr/bin/env", "-i", *(f"{k}={v}" for k, v in env.items()), *command])
        # Keep the pane after an unexpected exit so the reason is visible.
        # The launch goes through a private script: tmux refuses commands
        # longer than its message limit ("command too long"), which a long
        # standing identity passed as --system-prompt exceeds (Cuevanico,
        # 2026-12-11).
        script = self.state / "launch.sh"
        fd = os.open(script, os.O_CREAT | os.O_TRUNC | os.O_WRONLY | os.O_NOFOLLOW, 0o700)
        with os.fdopen(fd, "w") as out:
            out.write(inner + "\necho CLAUDE_EXITED=$?\nsleep 300\n")
        launch = "/bin/sh " + shlex.quote(str(script))
        self.tmux("new-session", "-d", "-s", "main", "-x", "160", "-y", "45", "-c", workspace, launch)
        if not (self.owned_server() and self.server_alive()):
            raise ValueError("Console session did not start inside its systemd unit")


    def clear_draft(self, timeout=CLEAR_DRAFT_TIMEOUT):
        """Empty an idle composer that still holds an earlier draft, so a new
        paste is submitted alone. Escape twice clears Claude Code's composer
        (Ctrl+U clears one line only; 2.1.346 observed). Keys are pressed only
        on an idle console whose composer visibly holds text: never while it
        works (Escape interrupts), over a dialog, or on an empty composer (where
        a double Escape opens the rewind menu). The cleared text is kept in the
        console's private state. False when the draft is still there."""
        screen = self.screen()
        stale = composer_draft(screen)
        if not stale:
            return True

        def unsafe(panel):
            return live_working(panel) or blocking_dialog(panel) or self.attached_clients() != 0

        def still_same(panel):
            sections = re.split(r"(?m)^─{16,}\s*$", panel)
            return (len(sections) >= 3 and sections[-2].lstrip().startswith("❯")
                    and composer_draft(panel) == stale)

        if unsafe(screen) or not still_same(screen):
            return False
        self.key("Escape")
        time.sleep(.3)
        screen = self.screen()
        if unsafe(screen):
            return False
        if still_same(screen):
            self.key("Escape")
        deadline = time.monotonic() + timeout
        fallback_at = time.monotonic() + CLEAR_DRAFT_CANCEL_DELAY
        cancels = 0
        while time.monotonic() < deadline:
            time.sleep(.1)
            screen = self.screen()
            if unsafe(screen):
                return False
            if empty_composer(screen):
                fd = os.open(self.state / CLEARED_DRAFTS,
                             os.O_WRONLY | os.O_CREAT | os.O_APPEND | os.O_NOFOLLOW, 0o600)
                with os.fdopen(fd, "a") as out:
                    out.write(json.dumps({"at": int(time.time()), "draft": stale[:2000]}) + "\n")
                return True
            if composer_draft(screen) and not still_same(screen):
                return False
            if cancels < 2 and time.monotonic() >= fallback_at and still_same(screen):
                self.key("C-c")
                cancels += 1
                fallback_at = time.monotonic() + CLEAR_DRAFT_CANCEL_INTERVAL
        return False

    def paste(self, text):
        """True once the text left the composer. After False the text was not
        submitted if `paste_reached_enter` is False; otherwise only the
        transcript can tell."""
        self.paste_reached_enter = False
        marker = text.split("\n", 1)[0]
        if not self.clear_draft():
            return False
        draft_before = self.screen().rsplit("❯", 1)[-1]
        buffer = self.state / "paste"
        buffer.write_text(text)
        buffer.chmod(0o600)
        self.tmux("load-buffer", "-b", "gw", str(buffer))
        self.tmux("paste-buffer", "-p", "-d", "-b", "gw", "-t", "main")
        deadline = time.monotonic() + PASTE_DRAFT_TIMEOUT
        observed_at = None
        while time.monotonic() < deadline:
            screen = self.screen()
            draft = screen.rsplit("❯", 1)[-1]
            if "❯" in screen and draft != draft_before and (marker in draft or "[Pasted text" in draft):
                now = time.monotonic()
                # Claude can paint the paste label while still decoding the batch.
                if observed_at is None:
                    observed_at = now
                elif now - observed_at >= .6:
                    self.paste_reached_enter = True
                    return self.submit_draft(marker, draft_before)
            else:
                observed_at = None
            time.sleep(.1)
        return False

    def draft_submitted(self, marker, draft_before):
        """The composer no longer holds this paste: no more paste labels than
        before it and no visible first line of it. False while the composer is
        not on screen, so a repaint is never read as a submission."""
        screen = self.screen()
        if "❯" not in screen:
            return False
        draft = screen.rsplit("❯", 1)[-1]
        if draft.count(PASTED_LABEL) > draft_before.count(PASTED_LABEL):
            return False
        return marker not in draft or marker in draft_before

    def submit_draft(self, marker, draft_before):
        """Press Enter until the paste left the composer, at most
        PASTE_SUBMIT_ATTEMPTS times. Another Enter is pressed only while the
        paste is still visibly in the composer, so the text is submitted once.
        False when it is still there after the last attempt."""
        for _attempt in range(PASTE_SUBMIT_ATTEMPTS):
            self.key("Enter")
            deadline = time.monotonic() + PASTE_SUBMIT_WAIT
            while time.monotonic() < deadline:
                time.sleep(.2)
                if self.draft_submitted(marker, draft_before):
                    return True
        return False

    def key(self, name):
        self.tmux("send-keys", "-t", "main", name)

    def native_pid(self):
        """The native console process: the only child of the pane's launch shell."""
        out = self.tmux("display-message", "-p", "-t", "main", "#{pane_pid}", check=False, capture=True)
        pane = out.stdout.strip() if out.returncode == 0 else ""
        if not pane.isdigit():
            return None
        children = []
        for entry in os.listdir("/proc"):
            try:
                if entry.isdigit() and _proc_stat(int(entry))[0] == int(pane):
                    children.append(int(entry))
            except (OSError, ValueError, IndexError):
                continue
        return children[0] if len(children) == 1 else None

    def ready(self, timeout=60, *, code_mode=False):
        """Clear first-run prompts and wait for the input prompt."""
        deadline = time.monotonic() + timeout
        code_mode_confirmed = False
        while time.monotonic() < deadline:
            screen = self.screen()
            visible = re.sub(r"\s+", "", screen)
            if "CLAUDE_EXITED=" in visible:
                (self.state / "last-screen.txt").write_text(self.screen())
                raise ValueError("Console exited")
            if owner_dialog(screen):
                # Two consecutive captures, so a screen drawn half-way is not
                # read as the dialog. Fail at once; never press a key in it.
                time.sleep(.3)
                again = self.screen()
                if owner_dialog(again):
                    (self.state / "last-screen.txt").write_text(again)
                    raise OwnerDialog()
                continue
            if ("Code Mode (experimental)" in screen and "Yes, turn on Code Mode" in screen
                    and "No, start without it" in screen):
                if not code_mode:
                    raise ValueError("Unexpected Code Mode confirmation")
                selected_no = re.search(r"^\s*❯\s*No, start without it\s*$", screen, re.M)
                selected_yes = re.search(r"^\s*❯\s*Yes, turn on Code Mode\s*$", screen, re.M)
                if not code_mode_confirmed and selected_no:
                    self.key("Down")
                    time.sleep(.3)
                if not code_mode_confirmed and (selected_no or selected_yes):
                    self.key("Enter")
                    code_mode_confirmed = True
            elif "Yes,Itrustthisfolder" in visible or "Yes,Iaccept" in visible:
                self.key("Down")
                time.sleep(.3)
                self.key("Enter")
            elif "Selectloginmethod" in visible or "Paste code here" in visible:
                raise ValueError("Console login required")
            elif "Choosethetextstyle" in visible or "PressEntertocontinue" in visible:
                self.key("Enter")
            elif "❯" in screen and ("shift+tab" in screen or "for shortcuts" in screen):
                return True
            time.sleep(.5)
        (self.state / "last-screen.txt").write_text(self.screen())
        raise ValueError("Console not ready")



# Aggressive steering: a paired human's correction may cut exactly one running
# tool call when cutting it cannot lose or half-apply an effect. Anything not
# positively recognized as a wait, an observation or a read keeps running, and
# the correction is absorbed at the next native tool boundary as before.
STEER_DECISION_BYTES = 256 * 1024
STEER_LOCATE_SECONDS = 5.0
STEER_KILL_GRACE_SECONDS = 3.0
_SHELL_PUNCTUATION = set("();<>|&")
_SHELL_KEYWORDS = {"while", "until", "do", "done", "if", "then", "else", "elif", "fi", "!", "{", "}", "time"}
_WAITS = {"sleep", "wait", "true", "false", ":", "test", "[", "[[", "cd"}
_READS = {"echo", "printf", "cat", "head", "ls", "stat", "wc", "grep", "egrep", "fgrep", "rg", "pwd", "date", "ps", "pgrep",
          "du", "df", "free", "uptime", "id", "whoami", "hostname", "uname", "which", "type", "file",
          "readlink", "realpath", "basename", "dirname", "uniq", "cut", "tr", "jq", "column", "diff",
          "cmp", "sha256sum", "sha1sum", "md5sum", "nl", "seq", "less", "more", "lsof", "ss", "nproc",
          "tac", "rev", "fold", "expand", "comm", "join", "paste", "od", "xxd", "hexdump", "strings"}
_FOLLOW = {"-f", "-F", "--follow", "--follow=name", "--follow=descriptor"}
_GIT_READS = {"status", "log", "show", "diff", "rev-parse", "ls-files", "ls-tree", "ls-remote", "blame",
              "grep", "cat-file", "describe", "shortlog", "merge-base", "rev-list", "name-rev", "whatchanged"}
_GH_READS = {("run", "watch"), ("run", "view"), ("run", "list"), ("pr", "view"), ("pr", "checks"),
             ("pr", "list"), ("pr", "diff"), ("pr", "status"), ("issue", "view"), ("issue", "list"),
             ("issue", "status"), ("release", "view"), ("release", "list"), ("repo", "view"),
             ("workflow", "list"), ("workflow", "view"), ("search", "issues"), ("search", "prs"),
             ("search", "code"), ("search", "repos"), ("search", "commits")}
_SYSTEMCTL_READS = {"status", "is-active", "is-failed", "is-enabled", "show", "list-units",
                    "list-timers", "list-unit-files", "cat"}
_JOURNAL_WRITES = ("--vacuum", "--rotate", "--flush", "--sync", "--relinquish-var", "--setup-keys",
                   "--update-catalog")
_FIND_WRITES = {"-delete", "-exec", "-execdir", "-ok", "-okdir", "-fprint", "-fprint0", "-fprintf", "-fls"}
_CURL_WRITES = ("-o", "-O", "--output", "--remote-name", "-X", "--request", "-d", "--data", "-F",
                "--form", "-T", "--upload-file", "-K", "--config", "-c", "--cookie-jar", "-D",
                "--dump-header", "--json", "-I", "--head")


def _shell_tokens(command):
    lexer = shlex.shlex(command.replace("\n", " ; "), posix=True, punctuation_chars=True)
    lexer.whitespace_split = True
    return list(lexer)


def _shell_segments(command):
    """Simple commands of a shell line, or None when it redirects output to a file."""
    segments, words, target = [], [], None
    for token in _shell_tokens(command):
        if target is not None:
            if target == ">" and token != "/dev/null" and not token.isdigit() and token != "-":
                return None
            target = None
            continue
        if token and set(token) <= _SHELL_PUNCTUATION:
            if "<<" in token:
                return None
            if ">" in token:
                target = ">"
                if words and words[-1].isdigit():
                    words.pop()
                continue
            if token == "<":
                target = "<"
                continue
            if words:
                segments.append(words)
            words = []
            continue
        words.append(token)
    if target is not None:
        return None
    if words:
        segments.append(words)
    return segments


def _command_kind(argv):
    """'wait', 'observation' or 'read' for an effect-free simple command; None otherwise."""
    while argv and (argv[0] in _SHELL_KEYWORDS or re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*=.*", argv[0])):
        argv = argv[1:]
    if not argv:
        return "wait"
    name, args = os.path.basename(argv[0]), argv[1:]
    if name == "for":
        return "wait"  # the loop header only binds words; its body is classified separately
    if name == "timeout":
        while args and args[0].startswith("-"):
            args = args[2:] if args[0] in ("-s", "--signal", "-k", "--kill-after") else args[1:]
        return _command_kind(args[1:]) if len(args) > 1 else None
    if name in _WAITS:
        return "wait"
    if name == "tail":
        return "observation" if _FOLLOW & set(args) or any(re.fullmatch(r"-[A-Za-z]*f[A-Za-z]*", a)
                                                           for a in args) else "read"
    if name in _READS:
        return "read"
    if name == "sort":
        return None if any(a in ("-o", "--output") or a.startswith("--output=") or
                           (a.startswith("-o") and len(a) > 2) for a in args) else "read"
    if name == "find":
        return None if _FIND_WRITES & set(args) else "read"
    if name == "git":
        while args and args[0].startswith("-"):
            args = args[2:] if args[0] in ("-C", "-c", "--git-dir", "--work-tree") else args[1:]
        if not args or args[0] not in _GIT_READS or any(a in ("--output", "-o") or a.startswith("--output=")
                                                         for a in args):
            return None
        return "read"
    if name == "gh":
        if len(args) >= 2 and (args[0], args[1]) in _GH_READS:
            if any(a in ("--web", "-w") for a in args):
                return None
            return "observation" if args[1] == "watch" or "--watch" in args else "read"
        if args and args[0] == "api":
            for index, arg in enumerate(args):
                if arg in ("-f", "-F", "--field", "--raw-field", "--input") or arg.startswith(
                        ("--field=", "--raw-field=", "--input=")):
                    return None
                if arg in ("-X", "--method") and (index + 1 >= len(args) or args[index + 1].upper() != "GET"):
                    return None
                if arg.startswith("--method=") and arg.split("=", 1)[1].upper() != "GET":
                    return None
            return "read"
        return None
    if name == "systemctl":
        verbs = [a for a in args if not a.startswith("-")]
        return "read" if verbs and verbs[0] in _SYSTEMCTL_READS else None
    if name == "journalctl":
        if any(a.startswith(_JOURNAL_WRITES) for a in args):
            return None
        return "observation" if any(a in ("-f", "--follow") for a in args) else "read"
    if name == "curl":
        if any(a in _CURL_WRITES or a.startswith(tuple(f"{flag}=" for flag in _CURL_WRITES if flag.startswith("--")))
               or (a.startswith("-") and not a.startswith("--") and len(a) > 2
                   and set(a[1:]) & set("oOXdFTKcDI")) for a in args):
            return None
        return "read"
    return None


def classify_shell(command):
    """Return (cancellable, label) for one Bash tool command line."""
    if not isinstance(command, str) or not command.strip() or len(command) > 8192:
        return False, "unclassified"
    if any(marker in command for marker in ("`", "$(", "<(", ">(")):
        return False, "substitution"
    try:
        segments = _shell_segments(command)
    except ValueError:
        return False, "unclassified"
    if segments is None:
        return False, "writes_file"
    kinds = set()
    for argv in segments:
        kind = _command_kind(argv)
        if kind is None:
            return False, "may_have_effects"
        kinds.add(kind)
    for label in ("observation", "wait", "read"):
        if label in kinds:
            return True, label
    return False, "unclassified"


def decide_tool(name, tool_input):
    """The decider: (True, label) only for a tool call that can be cut without losing an effect."""
    if name != "Bash" or not isinstance(tool_input, dict):
        # In-process tools (Read, Poll, Monitor, Edit, REPL, MCP, subagents) have
        # no exact per-call cancel in the console; Escape would end the turn.
        return False, "in_process_tool" if name in ("Read", "Grep", "Glob", "Poll", "Monitor", "TaskOutput",
                                                    "WebFetch", "WebSearch") else "may_have_effects"
    if tool_input.get("run_in_background") is True:
        return False, "background_launch"
    return classify_shell(tool_input.get("command"))


def _proc_stat(pid):
    raw = Path(f"/proc/{pid}/stat").read_text()
    fields = raw[raw.rindex(")") + 2:].split()
    return int(fields[1]), int(fields[2]), int(fields[19])  # ppid, pgrp, starttime


def _boot_time():
    for line in Path("/proc/stat").read_text().splitlines():
        if line.startswith("btime "):
            return int(line.split()[1])
    return 0


def tool_processes(root_pid, command, not_before=None):
    """Direct shell children of the native process running exactly this Bash command."""
    quoted = "'" + command.replace("'", "'\"'\"'") + "'"
    needles = {f"eval {quoted}", f"eval {shlex.quote(command)}"}
    ticks = os.sysconf("SC_CLK_TCK")
    boot = _boot_time() if not_before is not None else 0
    found = []
    for entry in os.listdir("/proc"):
        if not entry.isdigit():
            continue
        pid = int(entry)
        try:
            ppid, pgrp, started = _proc_stat(pid)
            if ppid != root_pid:
                continue
            argv = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")
        except (OSError, ValueError, IndexError):
            continue
        if len(argv) < 3 or argv[1] != b"-c":
            continue
        script = argv[2].decode(errors="replace")
        if not any((index := script.find(needle)) >= 0 and script[index + len(needle):index + len(needle) + 1]
                   in ("", " ", ";", "\n") for needle in needles):
            continue
        if not_before is not None and boot + started / ticks < not_before - 5:
            continue
        found.append((pid, pgrp, started))
    return found


def _row_epoch(row):
    stamp = row.get("timestamp")
    if not isinstance(stamp, str):
        return None
    try:
        from datetime import datetime
        return datetime.fromisoformat(stamp.replace("Z", "+00:00")).timestamp()
    except ValueError:
        return None


# Aggressive steering modes per console profile, one per input kind:
# "aggressiveSteer" for typed text ("off" | "auto" | "on"; true means "on")
# and "aggressiveSteerVoice" for voice ("off" | "auto" | "on" | "reactive";
# true means "reactive"). false or a missing key means "off".
TEXT_STEER_MODES = ("off", "auto", "on")
VOICE_STEER_MODES = ("off", "auto", "on", "reactive")


def steer_modes(profile):
    text, voice = profile.get("aggressiveSteer"), profile.get("aggressiveSteerVoice")
    return {"text": "on" if text is True else text if text in TEXT_STEER_MODES else "off",
            "voice": "reactive" if voice is True else voice if voice in VOICE_STEER_MODES else "off"}


steer_intent = _load_sibling("steer_intent")

class SteerDecider:
    """Cut one exact running tool call for a waiting human correction, or defer it."""

    def __init__(self, root_pid, record, *, clock=time.monotonic):
        self.root_pid = root_pid
        self.record = record
        self.clock = clock
        self.inflight = {}
        self.urgent = set()
        self.decided = {}
        self.escalate = {}

    def observe(self, row, native):
        if row.get("isSidechain") or row.get("isVirtual") or row.get("sessionId") not in (None, native):
            return
        content = (row.get("message") or {}).get("content")
        if not isinstance(content, list):
            return
        for item in content:
            if not isinstance(item, dict):
                continue
            if row.get("type") == "assistant" and item.get("type") == "tool_use" and isinstance(item.get("id"), str):
                self.inflight[item["id"]] = (str(item.get("name", ""))[:128], item.get("input"), _row_epoch(row))
            elif row.get("type") == "user" and item.get("type") == "tool_result":
                self.inflight.pop(item.get("tool_use_id"), None)

    def steer(self, sid):
        self.urgent.add(sid)

    def accepted(self, sid):
        self.urgent.discard(sid)

    def _decide(self, tool_id, name, decision, reason):
        self.decided[tool_id] = decision
        self.record({"toolUseId": tool_id[:128], "tool": name, "decision": decision, "reason": reason})

    def tick(self):
        now = self.clock()
        for tool_id, (pgrp, started, at) in list(self.escalate.items()):
            if tool_id not in self.inflight:
                del self.escalate[tool_id]
            elif now >= at:
                del self.escalate[tool_id]
                try:
                    if _proc_stat(pgrp)[2] == started:
                        os.killpg(pgrp, signal.SIGKILL)
                except (OSError, ValueError, IndexError):
                    pass
        if not self.urgent or not self.inflight:
            return
        if len(self.inflight) > 1:
            for tool_id, (name, _, _) in self.inflight.items():
                if tool_id not in self.decided:
                    self._decide(tool_id, name, "deferred", "parallel_tools")
            return
        tool_id, (name, tool_input, started_at) = next(iter(self.inflight.items()))
        state = self.decided.get(tool_id)
        if state is None:
            cancellable, label = decide_tool(name, tool_input)
            if not cancellable:
                return self._decide(tool_id, name, "deferred", label)
            state = self.decided[tool_id] = ("locating", now + STEER_LOCATE_SECONDS, label)
        if not isinstance(state, tuple):
            return
        _, until, label = state
        root = self.root_pid() if callable(self.root_pid) else self.root_pid
        found = tool_processes(root, tool_input["command"], started_at) if root else []
        if len(found) > 1:
            return self._decide(tool_id, name, "deferred", "ambiguous_process")
        if not found:
            if now >= until:
                self._decide(tool_id, name, "deferred", "process_not_found")
            return
        pid, pgrp, started = found[0]
        try:
            if pgrp != pid or pgrp == os.getpgid(root):
                return self._decide(tool_id, name, "deferred", "shared_process_group")
            os.killpg(pgrp, signal.SIGTERM)
        except OSError:
            return self._decide(tool_id, name, "deferred", "process_not_found")
        self.escalate[tool_id] = (pgrp, started, now + STEER_KILL_GRACE_SECONDS)
        # One cut per waiting correction: if it is not absorbed at this
        # boundary, later tools run normally and it waits for the next one.
        self.urgent.clear()
        self._decide(tool_id, name, "cancelled", label)


def steer_decision_log(state):
    """Diagnostics only: bounded local JSONL beside the console state, never user-visible."""
    return bounded_log(state, "steer-decisions.jsonl")


def turn_wait_log(state):
    """Diagnostics only: when a committed turn waited (workspace lease, provider quota)."""
    return bounded_log(state, "turn-waits.jsonl")


def console_notice(profile, source, text):
    """Best-effort visible notice in the console's topic through Gateway's owner control.

    `source` deduplicates the notice: Gateway takes UUIDs only, so it goes as one
    derived from it (#1693). The notice never carries diagnostics.
    """
    forward = profile.get("forward")
    if not isinstance(forward, dict) or not all(
            isinstance(forward.get(key), str) and forward[key] for key in ("chat", "thread", "gateway", "config")):
        return False
    source = str(uuid5(NAMESPACE_URL, f"console-notice/{forward['chat']}/{forward['thread']}/{source}"))
    try:
        result = subprocess.run([forward["gateway"], "--control", forward["config"], "topics", "console-output",
                                 forward["chat"], forward["thread"], source,
                                 base64.b64encode(text.encode()).decode()], capture_output=True, timeout=30)
    except (OSError, subprocess.SubprocessError):
        return False
    return result.returncode == 0


LEASE_NOTICE = ("Recibido. Lo empiezo apenas termine otra conversación que está trabajando "
                "en la misma carpeta.")
# A lease that frees within this time needs no notice.
LEASE_NOTICE_SECONDS = 10


def quota_notice(limit):
    reset = limit.get("resets_at") if isinstance(limit, dict) else None
    when = ""
    if isinstance(reset, (int, float)):
        # People read Argentina's time (UTC-3); the machines keep UTC.
        local = datetime.fromtimestamp(reset, timezone(timedelta(hours=-3)))
        when = " hasta las " + local.strftime("%H:%M") + " (hora de Argentina)"
    return (f"Esta cuenta llegó a su límite de uso{when}. Tu mensaje quedó recibido: "
            "sigo con otra cuenta o cuando se libere el límite.")


def bounded_log(state, name):
    """A bounded local JSONL beside the console state, never user-visible."""
    path = state / name

    def write(entry):
        try:
            if path.exists() and path.stat().st_size > STEER_DECISION_BYTES:
                os.replace(path, path.with_suffix(".jsonl.1"))
            fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_APPEND | os.O_NOFOLLOW, 0o600)
            with os.fdopen(fd, "a") as stream:
                stream.write(json.dumps(dict(at=round(time.time(), 3), **entry), sort_keys=True) + "\n")
        except OSError:
            pass
    return write


class Journal:
    """Follow the native transcript delta for one Gateway turn."""

    def __init__(self, path):
        self.path = path
        self.offset = path.stat().st_size if path.exists() else 0
        self.rows = []

    def poll(self):
        """The new complete rows, one by one. `offset` is the end of the last row
        handed out, so a turn that closes halfway accounts for no row it did
        not take: the forwarder starts there."""
        if not self.path.exists():
            return
        with open(self.path, "rb") as stream:
            stream.seek(self.offset)
            lines = list(forwarder.complete_rows(stream, 16 * 1024 * 1024))
        for line in lines:
            self.offset += len(line)
            try:
                row = json.loads(line)
            except ValueError:
                continue
            self.rows.append(row)
            yield row


def text_of(row):
    content = (row.get("message") or {}).get("content")
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return "".join(item.get("text", "") for item in content
                       if isinstance(item, dict) and item.get("type") == "text")
    return ""


def prompt_of(row):
    """User prompt text, or the prompt of a queued command absorbed mid-turn."""
    if row.get("type") == "user" and not row.get("isMeta") and not row.get("isSidechain"):
        return text_of(row)
    attachment = row.get("attachment")
    if isinstance(attachment, dict) and attachment.get("type") == "queued_command":
        return attachment.get("prompt") or ""
    return None


def exact_original_prompt(row, native, input_id):
    if row.get("sessionId") != native or row.get("type") != "user":
        return False
    return goal_guard.names_original(prompt_of(row), input_id)


def retained_input_receipt(path, native, input_id):
    matches = [row.get("uuid") for row in retained_transcript_rows(path, native)
               if exact_original_prompt(row, native, input_id)]
    if len(matches) != 1 or not cmw.canonical_uuid(matches[0]):
        raise ValueError("No unique native user receipt for the original")
    return {"inputId": input_id, "sessionId": native, "rootId": matches[0]}


def original_paste(console, packet, transcript, native, input_id):
    if console.paste(packet) is not False:
        return "submitted"
    try:
        retained_input_receipt(transcript, native, input_id)
        return "submitted"
    except (OSError, ValueError):
        pass
    if getattr(console, "paste_reached_enter", None) is not False:
        return "uncertain"
    screen = console.screen()
    if ("❯" not in screen or live_working(screen) or blocking_dialog(screen)
            or console.attached_clients() != 0):
        return "not_submitted"
    if console.paste(packet) is not False:
        return "submitted"
    try:
        retained_input_receipt(transcript, native, input_id)
        return "submitted"
    except (OSError, ValueError):
        return "not_submitted" if console.paste_reached_enter is False else "uncertain"


def native_quota_limit(row, now=None):
    """The window of a native subscription-limit refusal on the main thread, or None.

    The interactive console records the refusal as a synthetic assistant row
    with the typed `rate_limit` error and the provider's structured limit.
    Older builds carry only the fixed UTC text, read exactly as the SDK worker
    does. Anything else is not a quota boundary.
    """
    message = row.get("message") or {}
    if (row.get("type") != "assistant" or row.get("isSidechain") or row.get("error") != "rate_limit"
            or message.get("model") != "<synthetic>"):
        return None
    limit = {}
    info = row.get("quotaLimits")
    if not isinstance(info, dict):
        params = row.get("apiErrorParams")
        info = params.get("rate_limit_info") if isinstance(params, dict) else None
    if isinstance(info, dict) and info.get("status") == "rejected":
        if info.get("rateLimitType") in QUOTA_WINDOWS:
            limit["window"] = info["rateLimitType"]
        reset = info.get("resetsAt")
        if isinstance(reset, int) and not isinstance(reset, bool) and reset > 0:
            limit["resets_at"] = reset
    if "resets_at" in limit:
        return limit
    match = QUOTA_TEXT.match(text_of(row).strip())
    if not match:
        return limit
    # The refusal's clock time is relative to when it was recorded.
    observed = now if now is not None else (_row_epoch(row) or time.time())
    window, reset = quota_text_reset(match, observed)
    if limit.get("window", window) != window:
        return limit
    return {"window": window} if reset is None else {"window": window, "resets_at": reset}


def _tail_rows(path, limit=16 * 1024 * 1024):
    try:
        with open(path, "rb") as stream:
            size = os.fstat(stream.fileno()).st_size
            stream.seek(max(0, size - limit))
            data = stream.read()
    except FileNotFoundError:
        return []
    if size > limit:
        _, _, data = data.partition(b"\n")
    rows = []
    for line in data[:data.rfind(b"\n") + 1].splitlines():
        try:
            rows.append(json.loads(line))
        except ValueError:
            continue
    return rows


def native_continued_after_quota(transcript, native):
    """Whether the native session already worked again after its last quota refusal.

    The interactive console arms its own continuation at the reset while its
    process lives. A Gateway continuation must not repeat that work.
    """
    # Only work after the LAST refusal counts. A long session can hold earlier
    # refusals it already recovered from; reading those as "continued" refused
    # every Gateway continuation while the session sat paused at its newest one.
    refused = continued = False
    for row in _tail_rows(transcript):
        if row.get("sessionId") not in (None, native) or row.get("isSidechain"):
            continue
        if native_quota_limit(row) is not None:
            refused, continued = True, False
        elif refused and row.get("type") == "assistant" and not row.get("error"):
            continued = True
    return continued


def native_received_input(transcript, input_id):
    """Whether this exact Gateway input already reached the native transcript,
    as a prompt or still queued. A text that only quotes its marker does not
    count; a torn line that holds it does, so nothing is submitted twice."""
    marker = f"[Gateway original {input_id}]".encode()
    try:
        with open(transcript, "rb") as stream:
            for line in stream:
                if marker not in line:
                    continue
                try:
                    row = json.loads(line)
                except ValueError:
                    return True
                text = row.get("content") if row.get("type") == "queue-operation" else prompt_of(row)
                if isinstance(text, str) and goal_guard.names_original(text, input_id):
                    return True
    except FileNotFoundError:
        pass
    return False


def quota_stopped_agents(transcript):
    """Agent IDs of this session's subagents whose last reply was a quota refusal."""
    folder = transcript.with_suffix("") / "subagents"
    try:
        entries = sorted(folder.iterdir(), key=lambda path: path.stat().st_mtime, reverse=True)
    except (FileNotFoundError, NotADirectoryError):
        return []
    stopped = []
    for path in entries:
        match = AGENT_FILE.fullmatch(path.name)
        if not match or not path.is_file() or path.is_symlink():
            continue
        last = None
        for row in _tail_rows(path, 1024 * 1024):
            if row.get("type") == "assistant":
                last = row
        if last is not None and last.get("error") == "rate_limit":
            stopped.append(match.group(1))
            if len(stopped) == MAX_RESUMED_AGENTS:
                break
    return stopped


def quota_continuation_packet(packet, transcript):
    """A quota continuation: the original packet with the shared resume context."""
    context = QUOTA_BOUNDARY_CONTEXT
    agents = quota_stopped_agents(transcript)
    if agents:
        context += (" Background agents of this session stopped at that boundary: " + ", ".join(agents)
                    + ". Resume the ones whose results are still needed by sending each a short continuation"
                      " with SendMessage to its agent ID, instead of starting that work again.")
    return f"{packet}\n\n[Gateway resume context]\n{context}"


def retained_terminal_receipt(path, native, input_id, *, correction=False, published=()):
    """Read a finished original from the pinned console's native transcript.

    `published` holds the replies the console forwarder publishes as their
    own messages; such a reply is never also recovered as a turn's answer.
    """
    root = answer = summary = terminal = met = snapshot = None
    parents = {}
    for row in retained_transcript_rows(path, native):
        if row.get("uuid") and row.get("parentUuid"):
            parents[row["uuid"]] = row["parentUuid"]
        prompt = prompt_of(row)
        if goal_guard.names_original(prompt, input_id):
            if correction and row.get("type") == "attachment":
                continue  # The separate user row proves native incorporation.
            if root is not None or row.get("type") != "user":
                raise ValueError("Ambiguous original in native transcript")
            root = row
        elif root is not None and terminal is None:
            if prompt and prompt.strip() and row.get("type") == "user":
                raise ValueError("A different prompt precedes the terminal receipt")
            if row.get("type") == "assistant":
                message = row.get("message") or {}
                answer = row if message.get("stop_reason") == "end_turn" and text_of(row).strip() else None
                summary = met = snapshot = None
            if (answer and summary is None and row.get("parentUuid") == answer.get("uuid")
                    and completed_goal_status(row, None)):
                met = row  # The answer met a native goal set earlier in the session.
            if (answer and summary is None and row.get("type") == "attachment"
                    and (row.get("attachment") or {}).get("type") == "prompt_snapshot"
                    and row.get("parentUuid") in {answer.get("uuid"), met and met.get("uuid")} - {None}):
                snapshot = row  # Claude can record its prompt snapshot before the Stop summary.
            if answer and summary is None and guard_stop_summary(row):
                summary = terminal = row  # The guard ended the turn; no continuation follows.
            elif answer and row.get("type") == "system":
                if (row.get("subtype") == "stop_hook_summary"
                        and row.get("parentUuid") in {answer.get("uuid"), met and met.get("uuid"),
                                                      snapshot and snapshot.get("uuid")} - {None}
                        and row.get("preventedContinuation") is False):
                    summary = row
                elif (summary and row.get("subtype") == "turn_duration"
                      and row.get("parentUuid") == summary.get("uuid")):
                    terminal = row
    if not all(row and cmw.canonical_uuid(row.get("uuid")) for row in (root, answer, summary, terminal)):
        raise ValueError("No exact terminal receipt for the original")
    if correction:
        predecessor = answer["uuid"]
        for _ in range(len(parents)):
            predecessor = parents.get(predecessor)
            if predecessor == root["uuid"]:
                break
            if predecessor is None:
                raise ValueError("Native answer is not descended from this correction")
        else:
            raise ValueError("Native answer is not descended from this correction")
    if answer["uuid"] in published:
        raise ValueError("Native answer was published as its own message")
    text = text_of(answer).strip()
    if len(text.encode()) > 65000:
        raise ValueError("Native answer exceeds the retained result bound")
    return {"inputId": input_id, "sessionId": native, "rootId": root["uuid"],
            "answerId": answer["uuid"], "terminalId": terminal["uuid"], "text": text}



def guard_stop_summary(row, native=None):
    """The Stop receipt of a turn a Gateway-installed Stop hook ended with
    continue:false (the human-waiting guard, the session's own goal hold or
    the repetition guard's velocity breaker, each with its stopReason): no
    continuation follows, so it is
    the turn's terminal. Claude can write goal feedback, a stopped-continuation
    notice or a paused-goal line around it, in any order."""
    reason = row.get("stopReason")
    return (row.get("type") == "system" and row.get("subtype") == "stop_hook_summary"
            and not row.get("isSidechain") and row.get("preventedContinuation") is True
            and isinstance(reason, str) and bool(reason.strip())
            and (native is None or row.get("sessionId") == native)
            and bool(cmw.canonical_uuid(row.get("uuid"))))


def trust_workspace(config, workspace):
    """Accept the folder-trust dialog in the owner's config before launch."""
    path = Path(config) / ".claude.json"
    try:
        data = json.loads(path.read_text())
    except (FileNotFoundError, ValueError):
        return
    project = data.setdefault("projects", {}).setdefault(workspace, {})
    if project.get("hasTrustDialogAccepted") is True:
        return
    project["hasTrustDialogAccepted"] = True
    temp = path.with_name(path.name + ".console-tmp")
    temp.write_text(json.dumps(data, indent=2))
    temp.chmod(0o600)
    os.replace(temp, path)


HUMAN_WAITING_ROOT = Path.home() / ".local/state/dm-human-waiting"
# The running turn's human steers that still owe a visible answer
# (human-waiting-hook.py refuses main-thread tools until it is written).
LOOP_GUARD_SPOOL = "loop-guard-alerts.jsonl"
# After the loop guard's PostToolUse stop, Claude writes no Stop hook and no
# assistant terminal; once the console settles (or after this bound) the
# guard's own record closes the turn.
LOOP_GUARD_SETTLE_SECONDS = 3
LOOP_GUARD_BOUND_SECONDS = 60


def loop_guard_offset(state):
    try:
        return (Path(state) / LOOP_GUARD_SPOOL).stat().st_size
    except OSError:
        return 0


def loop_guard_stopped(state, offset, native):
    """Whether the console hook recorded a loop-guard stop (tool_loop_stop) of
    NATIVE after OFFSET in its own spool, and the new offset. The record is
    written by Gateway's hook (human-waiting-hook.py spool_alert), so this
    depends on nothing in Claude's transcript format."""
    path = Path(state) / LOOP_GUARD_SPOOL
    try:
        with open(path, "rb") as stream:
            size = os.fstat(stream.fileno()).st_size
            if size < offset:
                offset = 0  # replaced spool: read it from its start
            stream.seek(offset)
            raw = stream.read()
    except OSError:
        return False, offset
    end = raw.rfind(b"\n") + 1
    found = False
    for line in raw[:end].splitlines():
        try:
            entry = json.loads(line)
        except ValueError:
            continue
        if isinstance(entry, dict) and entry.get("decision") == "tool_loop_stop" and entry.get("session") == native:
            found = True
    return found, offset + end


STEERS_OWED = "steers-owed.json"
STEERS_OWED_SCHEMA = "telecodex.steers-owed/v1"
# A worker that died without its finally leaves no lasting refusal.
STEERS_OWED_TTL_SECONDS = 3600


def human_opening(start, text):
    """(opened, here) for the original that opens a turn: whether the paired
    human wrote it, and whether it was written in this console's own topic,
    where the turn's answer goes. A routed original (web, Holodeck, the general
    conversation) names its author and source in Gateway's provenance line."""
    if start.get("humanOriginal") is True:
        return True, True
    line = next((line for line in text.splitlines() if line.startswith("Transport provenance: ")), None)
    if line is None or SESSION_AUTHORED not in text:
        return False, False
    try:
        source = json.loads(line[len("Transport provenance: "):])
    except ValueError:
        return False, False
    if (not isinstance(source, dict) or type(source.get("original_human_author")) is not int
            or source.get("author") is not None):
        return False, False
    origin, target = source.get("source_message"), source.get("target")
    return True, (isinstance(origin, dict) and isinstance(target, dict) and "chat_id" in target
                  and all(origin.get(key) == target.get(key) for key in ("chat_id", "thread_id")))


def owe_first_words(state, turn, transcript=None, offset=0, now=None):
    """Record that the turn a paired human original opens owes its first words
    (human-waiting-hook.py opening_decision), before the original is typed.

    With `transcript` the words go to the human at once: the opening is kept in
    its own file, which outlives this worker and this turn. From here on only
    the forwarder writes it (console-forwarder.py first_words_step), so an
    input submitted again never resets it: it keeps where the search is, who may
    read the words and what is owed. True when it was created here; only then,
    and only when the original was provably not submitted, the caller removes it."""
    now = time.time() if now is None else now
    created = transcript is not None and not os.path.lexists(goal_guard.opening_path(state, turn))
    if created:
        private_replace(goal_guard.opening_path(state, turn), json.dumps({
            "turn": turn, "transcript": str(transcript), "offset": offset, "createdAt": now,
            "answered": None, "audience": "human", "notice": None}))
    private_replace(Path(state) / STEERS_OWED, json.dumps({
        "schema": STEERS_OWED_SCHEMA, "turn": turn, "opening": turn, "steers": [],
        "validUntil": int(now + STEERS_OWED_TTL_SECONDS)}))
    return created


def owe_steer_reply(state, turn, sid, live, now=None):
    """Record that the human steer `sid`, pasted into the running turn `turn`,
    owes a visible answer. `live`: the steer asked for a marked reply. A
    record that cannot be written leaves the turn as it was (never raises)."""
    try:
        _owe_steer_reply(state, turn, sid, live, now)
    except OSError:
        pass


def _owe_steer_reply(state, turn, sid, live, now=None):
    now = time.time() if now is None else now
    path = Path(state) / STEERS_OWED
    try:
        owed = json.loads(path.read_text())
    except (OSError, ValueError):
        owed = None
    if not (isinstance(owed, dict) and owed.get("turn") == turn and isinstance(owed.get("steers"), list)):
        owed = {"schema": STEERS_OWED_SCHEMA, "turn": turn, "steers": []}
    owed["steers"] = [item for item in owed["steers"] if isinstance(item, dict) and item.get("id") != sid]
    owed["steers"].append({"id": sid, "live": bool(live), "since": int(now)})
    owed["validUntil"] = int(now + STEERS_OWED_TTL_SECONDS)
    private_replace(path, json.dumps(owed))


def release_steer_replies(state, answered, opening=False):
    """Drop answered steers (and, with `opening`, the owed first words) from the
    owed record; remove it once nothing is left."""
    path = Path(state) / STEERS_OWED
    try:
        owed = json.loads(path.read_text())
    except (OSError, ValueError):
        return
    if not isinstance(owed, dict) or not isinstance(owed.get("steers"), list):
        path.unlink(missing_ok=True)
        return
    left = [item for item in owed["steers"] if isinstance(item, dict) and item.get("id") not in answered]
    released = opening and owed.pop("opening", None) is not None
    if len(left) == len(owed["steers"]) and not released:
        return
    try:
        if left or owed.get("opening"):
            private_replace(path, json.dumps({**owed, "steers": left}))
        else:
            path.unlink(missing_ok=True)
    except OSError:
        pass


def human_waiting_marker(state, directory=None):
    """The marker Gateway writes while a paired human original waits for this
    console; the console is named by its Gateway session (the state name)."""
    return Path(directory or HUMAN_WAITING_ROOT) / f"{Path(state).name}.json"


def human_waiting_pre_hook(state, directory=None):
    """The guard's PreToolUse hook. Its command starts with a shell test of the
    marker and of the turn's owed replies, so a turn with nobody waiting and no
    unanswered human steer runs no interpreter at all."""
    script = str(adapter_link(state) / "human-waiting-hook.py")
    marker = str(human_waiting_marker(state, directory))
    owed = str(Path(state) / STEERS_OWED)
    def run(mode):
        return " ".join(shlex.quote(part) for part in (sys.executable, "-B", script, mode, marker, str(state)))

    command = "/bin/sh -c " + shlex.quote(
        f"[ -e {shlex.quote(marker)} ] || [ -e {shlex.quote(owed)} ] || exit 0; exec {run('pre-human')}")
    return [{"hooks": [{"type": "command", "command": command}]},
            {"matcher": "Poll", "hooks": [{"type": "command", "command": run("pre-poll")}]}]


def hooks_settings(state, pool=None, waiting_dir=None):
    # One Stop hook: the event log plus the human-waiting guard's Stop side.
    hook = [sys.executable, "-B", str(adapter_link(state) / "console-hook.py"), str(state / "events.jsonl")]
    command = " ".join(shlex.quote(part) for part in hook)
    entry = [{"hooks": [{"type": "command", "command": command}]}]
    stop_hook = hook + [str(human_waiting_marker(state, waiting_dir))]
    stop = [{"hooks": [{"type": "command", "command": " ".join(shlex.quote(part) for part in stop_hook)}]}]
    # Claude Code hands its status line command the account windows; keep them for /status.
    status = [sys.executable, "-B", str(adapter_link(state) / "console-statusline.py"),
              str(state / "statusline.json")]
    if pool:
        # The same windows reach the pool's slot accounting, also between Gateway turns.
        status.append(str(pool))
    # Dialog tools wait for an answer at the terminal, which nobody watches;
    # without them Claude asks in its reply and the turn can settle.
    # PostToolUse(Failure): the loop guard inside one turn (human-waiting-hook.py tool_decision).
    # PermissionRequest: Claude Code still raises some permission modals under
    # bypassPermissions (a subagent's "Dangerous rm operation on statically-
    # unresolvable target" froze Eko's PsicopoMPo console, 2026-12-10). Nobody
    # answers a console's terminal, so the hook answers the mode the session
    # already chose. It was installed by hand in ITACA's seat profiles only;
    # shipping it here reaches every body's consoles.
    permission = [sys.executable, "-B", str(adapter_link(state) / "permission-request.py")]
    permission_request = [{"matcher": "*", "hooks": [
        {"type": "command", "command": " ".join(shlex.quote(part) for part in permission), "timeout": 10}]}]
    return {"hooks": {"Stop": stop, "UserPromptSubmit": entry,
                      "PreToolUse": human_waiting_pre_hook(state, waiting_dir),
                      "PostToolUse": entry, "PostToolUseFailure": entry,
                      "PermissionRequest": permission_request},
            "permissions": {"deny": [*TERMINAL_DIALOG_TOOLS, *CLAUDE_AI_PUBLICATION_TOOLS]},
            # Nobody reads a console's suggested next prompt, and its faint text
            # in the composer looked like a typed draft (visible_screen).
            "promptSuggestionEnabled": False,
            "statusLine": {"type": "command", "command": " ".join(shlex.quote(part) for part in status)},
            "skipDangerousModePermissionPrompt": True}



def write_settings(state, plugins=None, pool=None, waiting_dir=None):
    settings = state / "settings.json"
    selected = {"enabledPlugins": plugins} if plugins is not None else {}
    settings.write_text(json.dumps({**selected, **hooks_settings(state, pool, waiting_dir)}))
    settings.chmod(0o600)
    return settings


def launch_command(profile, native, resume, state, start, options=None):
    # A pooled console loads the pool's canonical plugin set; whatever a slot's
    # own settings enable beyond it is switched off, whichever slot serves.
    plugins = (account_pool.session_plugins(profile["accountPoolFile"], profile.get("configurationDirectory"))
               if profile.get("accountPoolFile") else None)
    settings = write_settings(state, plugins, profile.get("accountPoolFile"), profile.get("humanWaitingDirectory"))
    options = system_prompt_options(start, profile["binary"]) if options is None else list(options)
    skills = profile.get("sharedSkillsDirectory")
    if skills:
        plugin = state / "shared-skills"
        (plugin / ".claude-plugin").mkdir(parents=True, exist_ok=True)
        (plugin / ".claude-plugin" / "plugin.json").write_text(json.dumps({"name": "compaii-shared", "version": "1.0.0"}))
        link = plugin / "skills"
        if not link.is_symlink():
            link.symlink_to(skills)
        options.extend(("--plugin-dir", str(plugin)))
    mcp_args, _ = mcp_config(profile, state)
    if profile.get("strictMcpConfig") is True:
        # Only the servers selected here; a pool slot's own configuration
        # directory cannot add or replace one.
        mcp_args = [*mcp_args, "--strict-mcp-config"]
    command = [profile["binary"], "--resume" if resume else "--session-id", native,
               "--model", profile["model"], "--settings", str(settings),
               "--permission-mode", "bypassPermissions", *mcp_args, *options]
    if profile.get("effort"):
        command.extend(("--effort", profile["effort"]))
    return command



def system_prompt_options(start, binary):
    """The standing identity at the rank Gateway selected. Identity-first
    topics get it as the system prompt itself, followed by the reviewed
    operational appendix, as the SDK and Code Mode workers do; otherwise it
    leads the appended instructions."""
    identity = start.get("standingIdentity")
    identity = identity if isinstance(identity, str) and identity.strip() else None
    instructions = start.get("sessionInstructions")
    instructions = instructions if isinstance(instructions, str) and instructions.strip() else None
    if identity and start.get("standingIdentityFirst") is True:
        return ["--system-prompt", cmw.identity_first_prompt(identity, binary),
                *(["--append-system-prompt", instructions] if instructions else [])]
    parts = [part for part in (identity, instructions) if part]
    return ["--append-system-prompt", "\n\n".join(parts)] if parts else []


SYSTEM_PROMPT_FLAGS = ("--system-prompt", "--append-system-prompt")


def system_options_in(argv):
    """The system prompt flags and their values in a Claude command line."""
    found, index = {}, 0
    while index < len(argv) - 1:
        if argv[index] in SYSTEM_PROMPT_FLAGS:
            found[argv[index]] = argv[index + 1]
            index += 2
        else:
            index += 1
    return found


def standing_identity_stale(launched, start, binary):
    """Whether a running console was started without the standing identity at
    the rank this turn selects. Claude reads its system prompt only at start
    and a console outlives Gateway rollouts and identity revisions, so the
    worker reads the running process back instead of trusting its launch."""
    identity = start.get("standingIdentity")
    if launched is None or not isinstance(identity, str) or not identity.strip():
        return False
    if start.get("standingIdentityFirst") is True:
        return launched.get("--system-prompt") != cmw.identity_first_prompt(identity, binary)
    return "--system-prompt" in launched or not launched.get("--append-system-prompt", "").startswith(identity)


def restart_idle(console, profile, native):
    """Whether a resident console may be stopped now without losing work.

    Stopping the unit kills its whole control group, so idle means more than
    no spinner: no live working footer, no background subagent writing its
    transcript, no background shell or agent named in the footer, an empty
    composer (no unsent draft) and no person attached through tmux. An empty
    capture means tmux could not be read and counts as busy.
    """
    screen = console.screen()
    if not screen.strip() or live_working(screen) or not empty_composer(screen):
        return False
    footer = re.split(r"(?m)^─{16,}\s*$", screen.lower())[-1]
    if re.search(r"\b(?:background tasks?|shells?|agents?|monitors?)\b", footer):
        return False
    clients = getattr(console, "attached_clients", None)
    if clients is None or clients() != 0:
        return False
    return active_subagents(profile, native) == 0


def observe_original_in_transcript(transcript, native, input_id, original, *, before_boot=None):
    normalized = " ".join(original.split())
    if not normalized:
        raise ValueError("Original has no searchable text")
    fd = os.open(transcript, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        before = os.fstat(stream.fileno())
        if (not stat.S_ISREG(before.st_mode) or before.st_uid != os.getuid()
                or before.st_mode & 0o022 or not 0 < before.st_size <= 16 * 1024 * 1024):
            raise ValueError("Full native transcript is not safely readable")
        data = stream.read(before.st_size + 1)
        after = os.fstat(stream.fileno())
        named = os.stat(transcript, follow_symlinks=False)
    def fingerprint(info):
        return (info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns)
    if (len(data) != before.st_size or not data.endswith(b"\n")
            or fingerprint(before) != fingerprint(after) or fingerprint(after) != fingerprint(named)):
        raise ValueError("Native transcript changed or has an incomplete row")
    if before_boot is not None and before.st_mtime_ns >= before_boot * 1_000_000_000:
        raise ValueError("Native transcript changed since the host reboot")
    observed = False
    matching_native_rows = 0
    for line in data.splitlines():
        row = json.loads(line)
        if row.get("sessionId") != native or row.get("isSidechain"):
            continue
        matching_native_rows += 1
        prompt = prompt_of(row)
        if isinstance(prompt, str) and (
                goal_guard.names_original(prompt, input_id) or normalized in " ".join(prompt.split())):
            observed = True
    if not matching_native_rows:
        raise ValueError("Native transcript has no rows for the selected session")
    return {"state": "original_found" if observed else "original_not_observed",
            "transcriptSha256": hashlib.sha256(data).hexdigest(), "transcriptBytes": len(data),
            "originalSha256": hashlib.sha256(original.encode()).hexdigest(),
            "nativeRows": matching_native_rows}


def lifecycle_console(profile, request):
    native = request.get("sessionId")
    action = request.get("action")
    required = {"sessionId", "workspace", "action"}
    if action == "observe_original":
        required |= {"inputId", "originalText", "attemptFinishedUnix"}
    if (set(request) != required or not cmw.canonical_uuid(native)
            or action not in ("health", "park", "observe_original")
            or request["workspace"] != profile["workspace"]):
        raise ValueError("Lifecycle operation does not match the selected console")
    if action == "observe_original" and (
            not cmw.canonical_uuid(request["inputId"]) or not isinstance(request["originalText"], str)
            or type(request["attemptFinishedUnix"]) is not int or request["attemptFinishedUnix"] <= 0
            or not 0 < len(request["originalText"].encode()) <= 12 * 1024):
        raise ValueError("Select the exact original")
    console = Console(profile["topicId"])
    result = {"sessionId": native, "action": action}
    fd = os.open(console.state / "writer.lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "a") as lease:
        try:
            fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return {**result, "state": "refused", "reason": "console_writer_busy"}
        cold = console.has_no_resident_writer()
        if cold and action != "observe_original":
            return {**result, "state": "not_live"}
        if not cold and (not console.owned_server() or console.running_session() != native):
            return {**result, "state": "refused", "reason": "console_binding_changed"}
        try:
            config = selected_config(profile, native, read_only=True)
        except (OSError, ValueError, sqlite3.Error):
            return {**result, "state": "refused", "reason": "native_transcript_unavailable"}
        transcript = cmw.workspace_transcript(config, profile["workspace"], native)
        if not transcript.is_file() or transcript.is_symlink():
            return {**result, "state": "refused", "reason": "native_transcript_unavailable"}
        if any((console.state / marker).exists() for marker in ("turn-active", "turn-goal", STEERS_OWED)):
            return {**result, "state": "refused", "reason": "console_turn_unsettled"}
        if cold:
            boot = next(int(line.split()[1]) for line in Path("/proc/stat").read_text().splitlines()
                        if line.startswith("btime "))
            if (boot <= request["attemptFinishedUnix"]
                    or console.session_file().read_text().strip() != native):
                return {**result, "state": "not_live", "reason": "no_matching_reboot_boundary"}
            proof = observe_original_in_transcript(
                transcript, native, request["inputId"], request["originalText"], before_boot=boot)
            if not console.has_no_resident_writer():
                return {**result, "state": "refused", "reason": "console_changed_during_check"}
            return {**result, **proof, "inputId": request["inputId"],
                    "composer": "absent_after_reboot", "bootUnix": boot}
        screen = console.screen()
        if not empty_composer(screen) or blocking_dialog(screen) or live_working(screen):
            return {**result, "state": "refused", "reason": "console_composer_not_ready"}
        if re.search(r"/goal\s+active|\bbackground (?:tasks?|shells?|agents?|monitors?)\b", screen, re.I):
            return {**result, "state": "refused", "reason": "console_work_active"}
        if console.attached_clients() != 0:
            return {**result, "state": "refused", "reason": "console_has_client"}
        agents = transcript.with_suffix("") / "subagents"
        try:
            for agent in agents.iterdir():
                if AGENT_FILE.fullmatch(agent.name) and (
                        agent.is_symlink() or time.time() - agent.stat().st_mtime <= SUBAGENT_ACTIVE_SECONDS):
                    return {**result, "state": "refused", "reason": "console_agents_active"}
        except FileNotFoundError:
            if agents.exists() or agents.is_symlink():
                return {**result, "state": "refused", "reason": "console_agents_unreadable"}
        except OSError:
            return {**result, "state": "refused", "reason": "console_agents_unreadable"}
        if action == "health":
            return {**result, "state": "ready"}
        if action == "observe_original":
            proof = observe_original_in_transcript(transcript, native, request["inputId"], request["originalText"])
            if (console.running_session() != native or console.screen() != screen
                    or console.attached_clients() != 0):
                return {**result, "state": "refused", "reason": "console_changed_during_check"}
            return {**result, **proof, "inputId": request["inputId"], "composer": "empty"}
        if console.running_session() != native or console.screen() != screen or console.attached_clients() != 0:
            return {**result, "state": "refused", "reason": "console_changed_during_check"}
        console.stop()
        if not console.has_no_resident_writer():
            return {**result, "state": "unconfirmed", "reason": "console_exit_unconfirmed"}
        return {**result, "state": "parked"}


def resident_console_ids(unit_listing):
    selected = set()
    for line in unit_listing.splitlines():
        fields = line.split()
        if len(fields) < 4 or fields[2] != "active":
            continue
        match = re.fullmatch(r"dm-claude-console-([1-9][0-9]{0,18})\.service", fields[0])
        if match:
            selected.add(match.group(1))
    if len(selected) > 256:
        raise ValueError("Too many live console units to inventory")
    return sorted(selected, key=int)


def console_inventory():
    result = subprocess.run(
        ["systemctl", "--user", "list-units", "--plain", "--no-legend", "--no-pager",
         "--type=service", "--state=active", "dm-claude-console-*.service"],
        env=systemd_env(), check=True, capture_output=True, text=True, timeout=10,
    )
    return {"state": "observed", "sessions": resident_console_ids(result.stdout)}


IDENTITY_RESTART_DUE = "identity-restart-due"


def adapter_link(state):
    """Point the console's stable adapter path at the release serving this turn.

    Claude reads its settings and mcp.json when the console starts, and the
    console then outlives Gateway rollouts. Naming a release directory there
    would pin its hooks and MCP servers to that release for its whole life, so
    both name this link instead and every turn repoints it at the serving
    release.
    """
    link = state / "adapter"
    target = str(Path(__file__).resolve().parent)
    try:
        if os.readlink(link) == target:
            return link
    except FileNotFoundError:
        pass
    staged = state / f".adapter.{os.getpid()}"
    staged.unlink(missing_ok=True)
    os.symlink(target, staged)
    os.replace(staged, link)
    return link


def mcp_config(profile, state):
    """Write the console's MCP config; it never names a release directory."""
    adapter = adapter_link(state)
    servers = {}
    for name, server in (profile.get("mcpServers") or {}).items():
        servers[name] = {"type": "stdio", **server} if server.get("type", "stdio") == "stdio" else dict(server)
    binding = profile.get("sharedDmk")
    if binding:
        data = cmw.private_bytes(binding["bindingFile"])
        snapshot = state / "dmk-binding.json"
        snapshot.write_bytes(data)
        snapshot.chmod(0o600)
        servers["hmk"] = {"type": "stdio", "command": "/usr/bin/env",
                          "args": ["-i", "PATH=/usr/bin:/bin", f"HOME={profile['home']}",
                                   *binding["command"], "--binding", str(snapshot)]}
    foundation = profile.get("matrixFoundation")
    if isinstance(foundation, dict) and isinstance(foundation.get("command"), list):
        servers["matrix_foundation"] = {"type": "stdio", "command": foundation["command"][0],
                                        "args": foundation["command"][1:]}
    messaging = profile.get("matrixMessaging")
    if isinstance(messaging, dict) and isinstance(messaging.get("connection"), str):
        command = json.loads(cmw.private_bytes(messaging["connection"]))["command"]
        if (not isinstance(command, list) or len(command) != 6
                or command[1:5] != ["-I", "-m", "daimon_matrix.agent_chat", "--binding"]):
            raise ValueError("Invalid Matrix messaging connection")
        servers["matrix_chat"] = {"type": "stdio", "command": "/usr/bin/env",
                                  "args": ["-i", "PATH=/usr/bin:/bin", f"HOME={profile['home']}",
                                           command[0], *command[1:5], command[5], "mcp",
                                           *(["--object-tool-schemas"] if messaging.get("objectToolSchemas") else [])]}
    status_command = profile.get("matrixStatusCommand")
    if isinstance(status_command, list):
        status_config = state / "matrix-status.json"
        status_config.write_text(json.dumps({"command": status_command, "body": profile["body"]}))
        status_config.chmod(0o600)
        servers["matrix"] = {"type": "stdio", "command": sys.executable,
                             "args": ["-B", str(adapter / "console-status-mcp.py"), str(status_config)]}
    # Always present: the socket exists only while a Gateway turn grants the
    # controller, so a console started by a turn without it still has the tool
    # when a later turn grants it.
    servers["gateway"] = {"type": "stdio", "command": sys.executable,
                          "args": ["-B", str(adapter / "code-mode-mcp.py"), str(state / "controller.sock")]}
    config = state / "mcp.json"
    config.write_text(json.dumps({"mcpServers": servers}))
    config.chmod(0o600)
    return ["--mcp-config", str(config)], [f"mcp__{name}__*" for name in servers]


def events_since(state, offset):
    path = state / "events.jsonl"
    if not path.exists():
        return [], offset
    with open(path, "rb") as stream:
        stream.seek(offset)
        raw = stream.read()
    end = raw.rfind(b"\n") + 1
    rows = []
    for line in raw[:end].splitlines():
        try:
            rows.append(json.loads(line))
        except ValueError:
            pass
    return rows, offset + end


def refresh_console_config(console, profile):
    """Move a living console's hooks and MCP config to the release serving this turn.

    Hooks run through the stable link, so they follow it at once. A running
    console keeps the MCP servers it started with; the refreshed config takes
    effect when Claude next starts one. A failure here never refuses the turn.
    """
    try:
        write_settings(console.state, pool=profile.get("accountPoolFile"),
                       waiting_dir=profile.get("humanWaitingDirectory"))
        mcp_config(profile, console.state)
    except (OSError, ValueError) as error:
        print(f"Console MCP config refresh failed: {type(error).__name__}", file=sys.stderr, flush=True)


def ensure_forwarder(console, profile):
    """Keep one forwarder window running this release's forwarder."""
    forward = profile.get("forward")
    if not isinstance(forward, dict):
        return
    script = str(Path(__file__).with_name("console-forwarder.py"))
    windows = console.tmux("list-windows", "-t", "main", "-F", "#{window_name} #{pane_start_command}",
                           check=False, capture=True).stdout
    current = [line for line in windows.splitlines() if line.startswith("forwarder ")]
    pool = profile.get("accountPoolFile")
    if current and script in current[0] and (not pool or pool in current[0]):
        return
    if current:
        console.tmux("kill-window", "-t", "main:forwarder", check=False)
    console.tmux("new-window", "-d", "-t", "main", "-n", "forwarder",
                 " ".join(shlex.quote(str(part)) for part in [
                     sys.executable, "-B", script, console.state, forward["chat"], forward["thread"],
                     forward["gateway"], forward["config"],
                     *([pool] if pool else [])]))


def workspace_lease(workspace):
    """Exclusive lease on a workspace for one console turn, or None when another holds it.

    Several topics may select consoles in the same checkout. Their Git and file
    effects would interleave, so only one console turn works in a workspace at a
    time. The lease ends with the worker process.
    """
    real = os.path.realpath(workspace)
    locks = STATE_ROOT / "workspaces"
    locks.mkdir(parents=True, exist_ok=True, mode=0o700)
    path = locks / (hashlib.sha256(real.encode()).hexdigest()[:32] + ".lock")
    fd = os.open(path, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        os.close(fd)
        return None
    return fd


def sibling_working(console, workspace):
    """Another topic's resident console in this workspace that is still working."""
    real = os.path.realpath(workspace)
    for state in sorted(STATE_ROOT.iterdir()):
        if state == console.state or state.name == "workspaces" or not state.is_dir():
            continue
        try:
            recorded = (state / "workspace").read_text()
        except (FileNotFoundError, NotADirectoryError):
            continue
        if os.path.realpath(recorded) != real:
            continue
        try:
            other = Console(state.name)
        except ValueError:
            continue
        if other.server_alive() and other.working() and not passive_quota_wait(other.screen()):
            return state.name
    return None


def passive_quota_wait(screen):
    """A console only waiting on Claude's quota countdown: no turn, no spinner,
    no background shells or agents. It writes nothing in the workspace, so it
    must not hold siblings back (2026-12-08 18:06-18:20Z)."""
    footer = idle_quota_footer(screen)
    if not footer or re.search(r"\b(?:background tasks?|shells?|agents?)\b", footer):
        return False
    live = live_region(screen) or []
    return not any(SPINNER_LINE.match(line) or any(marker in line for marker in WORKING_MARKERS)
                   for line in live)


# Set by main() when a workspace lease must be awaited after the
# Gateway committed this turn: (console, workspace).
PENDING_WORKSPACE_LEASE = None
LEASE_POLL_SECONDS = 1.0
# A turn without the long-turn allowance must prepare within Gateway's
# 130-second deadline; it waits for a shared workspace for at most this long.
LEASE_PRECOMMIT_SECONDS = 100


def workspace_available(console, workspace):
    """Take the shared-workspace lease when no sibling console is working there."""
    if sibling_working(console, workspace):
        return None
    return workspace_lease(workspace)


def await_workspace(console, workspace, limit=None):
    """Queue behind another topic's console in the same workspace; never refuse a human."""
    started = time.monotonic()
    while True:
        held = workspace_available(console, workspace)
        if held is not None:
            return held
        if limit is not None and time.monotonic() - started >= limit:
            return None
        time.sleep(LEASE_POLL_SECONDS)


def idle_now(console):
    return not console.working()


def command_ready(console):
    """Whether a command can be typed right now: Claude idle, no dialog, and
    its whole composer on screen and empty. An unclear screen is not ready."""
    screen = console.screen()
    return empty_composer(screen) and not (live_working(screen) or blocking_dialog(screen))


def permission_modal(screen):
    return re.search(r"Do you want to proceed\?\s*"
                     r"(?:❯\s*)?1\. Yes[^\n]*\n\s*"
                     r"(?:❯\s*)?2\. No[^\n]*\n\s*Esc to cancel", screen) is not None


# Option labels Claude Code shows in its usage-limit menu. Their set and
# wording vary by plan, account role and whether auto-resume is armed.
QUOTA_MENU_LABELS = ("Stop and wait for limit to reset", "Wait here, then continue automatically",
                     "Don’t continue automatically", "Don't continue automatically",
                     "Ask your admin for more usage", "Switch to usage credits", "Add funds to continue",
                     "Upgrade your plan")
QUOTA_MENU_STOPS = ("Stop and wait for limit to reset", "Don’t continue automatically",
                    "Don't continue automatically", "Stop")
MENU_OPTION = re.compile(r"^\s*(❯)?\s*(\d{1,2})\.\s+(.*?)\s*$")
DIALOG_FOOTER = "Enter to confirm · Esc to cancel"


def menu_options(screen):
    """The numbered options of the last menu on screen: [(number, label, selected)]."""
    options = []
    for line in screen.splitlines():
        found = MENU_OPTION.match(line)
        if found:
            if options and int(found.group(2)) <= options[-1][0]:
                options = []
            options.append((int(found.group(2)), found.group(3), bool(found.group(1))))
    return options


def quota_menu(screen):
    """Claude's usage-limit menu, recognized by its structure, not one exact wording."""
    if "What do you want to do?" not in screen or DIALOG_FOOTER not in screen:
        return False
    labels = [label for _, label, _ in menu_options(screen)]
    return any(label.startswith(known) for label in labels for known in QUOTA_MENU_LABELS)


def record_blocking_dialog(console, screen):
    """Keep the owner-only screen of the last dialog that refused a turn, so its
    source can be named afterwards (#Refactor, 2026-12-08: five refusals with
    nothing that showed which dialog it was)."""
    try:
        path = console.state / "blocked-dialog.txt"
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as out:
            out.write(time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()) + "\n" + screen)
    except OSError:
        pass


def blocking_dialog(screen):
    """Any numbered selection dialog that holds the composer (permission, quota, trust, ...)."""
    if permission_modal(screen) or quota_menu(screen):
        return True
    tail = "\n".join(screen.splitlines()[-30:])
    return (("Enter to confirm" in tail or "Esc to cancel" in tail) and len(menu_options(tail)) >= 2
            and any(selected for _, _, selected in menu_options(tail)))


def dismiss_quota_menu(console, timeout=3):
    """Choose the menu's stop option, so no auto-resume stays armed, and see an empty composer."""
    screen = console.screen()
    if not quota_menu(screen):
        return False
    options = menu_options(screen)
    current = next((index for index, (_, _, selected) in enumerate(options) if selected), None)
    target = next((index for stop in QUOTA_MENU_STOPS for index, (_, label, _) in enumerate(options)
                   if label == stop or label.startswith(stop + " ")), None)
    if current is None or target is None:
        return False
    for _ in range(abs(target - current)):
        console.key("Down" if target > current else "Up")
    moved = menu_options(console.screen())
    if len(moved) != len(options) or not moved[target][2]:
        return False
    console.key("Enter")
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        screen = console.screen()
        if not blocking_dialog(screen) and empty_composer(screen):
            return True
        time.sleep(.1)
    return False


def composer_draft(screen):
    """The text the composer holds, "" when it is empty or not on screen: what
    follows "❯" between the composer's two separators. With only the lower one
    drawn, the lines after the last "❯" up to it; with none, one line. The
    faint prompt suggestion is already gone from the screen (visible_screen)."""
    if "❯" not in screen:
        return ""
    sections = re.split(r"(?m)^─{16,}\s*$", screen)
    if len(sections) >= 3 and "❯" in sections[-2]:
        return sections[-2].partition("❯")[2].strip()  # A draft can hold the glyph too.
    after = screen.rsplit("❯", 1)[-1]
    parts = re.split(r"(?m)^─{16,}\s*$", after, maxsplit=1)
    text = parts[0] if len(parts) > 1 else after.split("\n", 1)[0]
    return text.strip()


# Exactly an empty field between its two separators; anything else is not.
empty_composer = goal_guard.empty_composer


def quota_waiting(console):
    # The retry countdown itself offers Escape. Require the live composer and
    # both lines of its quota footer, never a notice printed in conversation.
    panel = console.screen().lower()
    composer, separator, footer = panel.rpartition("────────────────")
    if not separator or "❯" not in composer or "esc to interrupt" in footer:
        return False
    return ("usage limit reached · limit resets" in footer
            and any(line.strip().startswith("continuing automatically at ")
                    and (" · esc to cancel" in line.lower())
                    for line in footer.splitlines()))


def live_split(screen):
    """(live lines, lines of the last notice block) above the composer, or
    None without a composer.

    Conversation history keeps old notices such as "Usage limit reached ·
    continuing automatically at … · esc to cancel" after the countdown was
    cancelled. The live region is every line above the composer after the
    last notice ("●") block: the spinner, its task list and queued messages,
    however long. A notice wrapped onto indented continuation lines stays
    history.
    """
    sections = re.split(r"(?m)^─{16,}\s*$", screen.lower())
    if len(sections) < 3:
        return None
    live, block, notice = [], [], False
    for line in sections[-3].splitlines():
        if not line.strip():
            continue
        if not line[0].isspace():
            notice = line.startswith("●")
            if notice:
                live, block = [], []  # Everything above a notice is history.
        (block if notice else live).append(line.strip())
    return live, block


def live_region(screen):
    split = live_split(screen)
    return None if split is None else split[0]


def live_working(screen):
    """Whether the console is working now, read only from its live region
    and the footer below the composer. A spinner line ("✻ Thinking…") counts
    even when its "esc to interrupt" hint is cut off, and so does a tool call
    still running in the last notice block ("● Bash(…)" / "⎿  Running…")."""
    split = live_split(screen)
    if split is None:
        return any(marker in screen.lower() for marker in WORKING_MARKERS)
    live, block = split
    if any(SPINNER_LINE.match(line) for line in live) or any(RUNNING_TOOL.match(line) for line in block):
        return True
    footer = re.split(r"(?m)^─{16,}\s*$", screen.lower())[-1]
    return any(marker in part for part in live + [footer] for marker in WORKING_MARKERS)


def background_work(screen):
    """The footer reports background shells, tasks or agents still running."""
    return goal_guard.background_work(screen)


def idle_quota_footer(screen):
    sections = re.split(r"(?m)^─{16,}\s*$", screen.lower())
    if len(sections) < 3:
        return ""
    composer, footer = sections[-2:]
    live = live_region(screen) or []
    if (not re.fullmatch(r"\s*❯\s*", composer)
            or "usage limit reached · limit resets" not in footer
            or "esc to interrupt" in footer
            or any(SPINNER_LINE.match(line) or "esc to interrupt" in line for line in live)):
        return ""
    return footer


def release_quota_retry(console, native):
    footer = idle_quota_footer(console.screen())
    if not footer or re.search(r"\b(?:background tasks?|shells?|agents?)\b", footer):
        return False
    if not console.owned_server() or console.running_session() != native:
        return False
    if "continuing automatically" not in footer:
        return True
    if not any(line.strip().startswith("continuing automatically at ")
               and " · esc to cancel" in line for line in footer.splitlines()):
        return False
    deadline = time.monotonic() + 2
    console.key("Escape")
    while time.monotonic() < deadline:
        footer = idle_quota_footer(console.screen())
        if not footer or re.search(r"\b(?:background tasks?|shells?|agents?)\b", footer):
            return False
        if "continuing automatically" not in footer:
            return True
        time.sleep(.1)
    return False


def steer_reply_instructions(sid, goal):
    """Ask for an answer now to a human message that arrived during the work."""
    work = "goal work" if goal else "work"
    resume = "let the native goal continue" if goal else "continue the current work"
    return (
        "\n\n[Gateway delivery instructions]\n"
        "The paired human wrote this message while you were working. Before doing more "
        f"{work}, answer it now in assistant text, in the human's language, in one or two "
        "sentences: reply to what they asked, say briefly what you are doing, and ask whether "
        "to continue, unless the human requests silence or deferred reporting. Start the reply "
        "with this exact line, then put the answer below it:\n"
        f"[Gateway reply {sid}]\n"
        "After the answer, place this exact line before any progress or coverage report:\n"
        f"[Gateway end reply {sid}]\n"
        "Use these markers only for the answer to this message. A check-in needs "
        "an answer in assistant text rather than in a tool call or private reasoning; "
        "until the closed reply is visible, your tool calls are refused. "
        f"After the reply, {resume} unless the human asked you to stop or change it.\n"
        "Later, to tell the human about progress while you keep working, write a short "
        "update between a line [Gateway update] and a line [Gateway end update] in the "
        "message that calls your next tool; each such block is sent as its own message. "
        "Other text written beside tool calls is not shown to the human."
    )


def session_request_reply_instructions(sid, goal):
    """Ask for a marked live answer to another owned session's steered request."""
    resume = "let the native goal continue" if goal else "continue the current work"
    return (
        "\n\n[Gateway delivery instructions]\n"
        "Another owned session sent this request while you were working. To return an answer "
        "without waiting for the turn to end, put the answer and its <daimon-result> footer "
        "between these exact lines:\n"
        f"[Gateway reply {sid}]\n"
        f"[Gateway end reply {sid}]\n"
        "Use these markers only for the answer to this request (never for the human). "
        f"After the reply, {resume}."
    )


INTERIM_REPLIES = "interim-replies"
INTERIM_REPLIES_KEPT = 256


def forwarder_cursor(state):
    """(transcript file name, offset) the forwarder durably read, or (None, 0)."""
    try:
        cursor = json.loads((Path(state) / "forwarder-cursor").read_text())
        return Path(cursor["path"]).name, int(cursor["offset"])
    except (OSError, ValueError, KeyError, TypeError):
        return None, 0


def record_turn_rows(state, transcript, start, end=None):
    """Record which transcript rows this turn took, [file name, start, end]:
    their unlisted replies are turn answers, every other row is the forwarder's.
    `end` is None while the turn runs. A turn is kept, however many there are,
    until the forwarder's durable cursor passed it or left its transcript (it
    never returns to rows it left). Two turns become one entry only when no row
    lies between them. Only the worker, which holds the writer lease, writes
    the file. A worker that died never closed its turn: the next one closes it
    where it starts itself, because Gateway recovers that answer from the
    transcript. A record that cannot be read is never replaced: that raises."""
    state = Path(state)
    path = state / forwarder.TURN_ROWS
    try:
        turns = [[name, first, last] for name, first, last in json.loads(path.read_text())]
    except (FileNotFoundError, ValueError, TypeError):
        turns = [[transcript.name, 0, floor] for floor in [forwarder.forward_floor(state)] if floor]
    read, passed = forwarder_cursor(state)
    kept = []

    def keep(name, first, last):
        if kept and last is not None and kept[-1][0] == name and kept[-1][2] == first:
            kept[-1][2] = last
        else:
            kept.append([name, first, last])

    for name, first, last in turns:
        if last is None and (name, first) == (transcript.name, start):
            continue  # This turn's own open entry.
        if last is None:
            try:
                last = start if name == transcript.name else transcript.with_name(name).stat().st_size
            except OSError:
                pass  # Where it ended is not known: it stays open.
        if read is not None and name not in (read, transcript.name):
            continue
        if last is None or last > first and not (name == read and last <= passed):
            keep(name, first, last)
    if end is None or end > start:
        keep(transcript.name, start, end)
    private_replace(path, json.dumps(kept))


class CompleteReplies:
    """Complete main-thread replies of one Gateway turn that are not its answer.

    The turn publishes only its last reply. A complete reply (end_turn, with
    text) that any later main-thread text follows can no longer be that answer:
    a goal continuation, a background notification or a queued prompt kept the
    console working after it. `observe` returns such a superseded reply as
    (uuid, text) so the forwarder publishes it as its own message.
    """

    def __init__(self):
        self.candidate = None

    def observe(self, row, native):
        if (row.get("type") != "assistant" or row.get("isSidechain")
                or subscription_limit(row, native) is not None):
            return None
        text = text_of(row).strip()
        if not text:
            return None
        superseded, message = self.candidate, row.get("message") or {}
        complete = (row.get("sessionId") == native and message.get("stop_reason") == "end_turn"
                    and message.get("model") != "<synthetic>" and not row.get("error")
                    and cmw.canonical_uuid(row.get("uuid")))
        self.candidate = (row["uuid"], text) if complete else None
        return superseded


SESSION_AUTHORED = "[Interaction controller]"


def session_authored_steer(text):
    """A steer carrying another session's request or result, not the human's words."""
    return isinstance(text, str) and text.lstrip().startswith(SESSION_AUTHORED)


def steer_author_kind(message):
    """Classify a steer frame: 'human', 'session_request', or 'session_context'.

    A paired human steer (priority == 'human', or text not wrapped in Gateway's
    [Interaction controller] handoff packet) is 'human'. A session-authored
    [Interaction controller] packet with non-goal Transport provenance
    kind == 'session_request' is 'session_request' (eligible for an internal
    live steer_reply back to the caller); all other controller packets
    (session_result, claude_goal, quota_recovery) are 'session_context' and
    never get reply markers or steer_reply.
    """
    if not isinstance(message, dict) or message.get("priority") == "human":
        return "human"
    text = message.get("text")
    if not session_authored_steer(text):
        return "human"
    for line in text.splitlines():
        if line.startswith("Transport provenance: "):
            try:
                author = json.loads(line[len("Transport provenance: "):])
            except ValueError:
                break
            if (isinstance(author, dict) and author.get("kind") == "session_request"
                    and author.get("claude_goal") is not True):
                return "session_request"
            break
    return "session_context"


def prepare_steer(state, turn, message, live, goal):
    """(author kind, packet) for a steer frame pasted into the running turn.

    A human steer gets the reply instructions (with live replies) and is
    recorded as owing a visible answer: human-waiting-hook.py refuses the main
    thread's tools until the transcript shows it (never at Stop). Session
    requests get their own markers; session context gets none. Neither owes."""
    sid = message["id"]
    kind = steer_author_kind(message)
    attribution = "" if kind == "human" else "[attributed session context]\n"
    packet = f"[Gateway original {sid}]\n{attribution}{message['text']}"
    if kind == "session_request":
        if live:
            packet += session_request_reply_instructions(sid, goal)
    elif kind == "human":
        if live:
            packet += steer_reply_instructions(sid, goal)
        owe_steer_reply(state, turn, sid, live)
    return kind, packet


def split_marked_reply(text, steers):
    """(sid, reply, rest) when `text` opens with a closed marked reply to one of
    `steers`; `rest` is the text after the end marker, or "" when only a
    result footer (or nothing) follows it."""
    for sid in steers:
        marker = f"[Gateway reply {sid}]"
        if not text.startswith(marker + "\n"):
            continue
        closing = f"[Gateway end reply {sid}]"
        lines = text[len(marker) + 1:].splitlines(keepends=True)
        for index, line in enumerate(lines):
            if line.strip() == closing:
                reply = "".join(lines[:index]).strip()
                rest = "".join(lines[index + 1:]).strip()
                visible = re.sub(r"<daimon-result>.*?</daimon-result>", "", rest, flags=re.S).strip()
                return sid, reply, rest if visible else ""
        return None
    return None


def split_marked_replies(text, steers):
    """(blocks, rest) for one or more consecutive closed marked replies opening `text`."""
    blocks, remaining = [], text
    while remaining:
        split = split_marked_reply(remaining, steers)
        if not split:
            break
        sid, reply, rest = split
        blocks.append((sid, reply))
        remaining = rest
    return blocks, remaining


def consume_marked_replies(coordinates, reply, accepted, session, no_reply, published,
                           publish_single_human=False):
    """Process leading closed marked blocks in `reply` and return `(matched, turn_text)`.

    - `matched` is False when `reply` does not open with a closed marked block
      addressed to an accepted steer.
    - For a single human marked block with no trailing text on a live row
      (`publish_single_human=False`), returns `(True, answer)` without sending
      `steer_reply` early so the existing turn-end / GoalCorrectionReply path
      handles it cleanly.
    - Otherwise, publishes each eligible block (`sid not in no_reply` and not yet
      published) once via `steer_reply`, suppresses `no_reply` blocks, and returns
      `(True, rest)` where `rest` is `""` if no text for the human follows.
    """
    source, text = reply
    blocks, rest = split_marked_replies(text, accepted)
    if not blocks:
        return False, None
    if (len(blocks) == 1 and not rest and blocks[0][0] not in session
            and not publish_single_human):
        return True, blocks[0][1]
    for sid, answer in blocks:
        if answer and sid not in no_reply and sid not in published and cmw.canonical_uuid(source):
            cmw.send(coordinates, "steer_reply", id=sid, replyId=source, text=answer)
            published.add(sid)
    return True, rest


def publish_marked_reply(coordinates, reply, accepted, session, published):
    """The text after a marked reply, or None when nothing follows the marked block."""
    matched, rest = consume_marked_replies(coordinates, reply, accepted, session, session, published)
    return rest if matched and rest and split_marked_replies(reply[1], accepted)[1] else None


def marked_turn_text(coordinates, row, body, live, accepted, session, no_reply, published):
    """(text, is_turn_text) for one main-thread assistant row of a turn.

    Explicit progress updates ([Gateway update] blocks) in a message that calls
    a tool belong to the forwarder, which posts each once; they are never the
    turn's text. A closed marked reply to a human steer in such a message is
    published at once (steer_reply), not at the next tool result or the turn's
    end, and is not the turn's text either; one in a finished reply (end_turn)
    stays the turn's answer as before. Session-only blocks never become text
    for the human."""
    calls_tool = (row.get("message") or {}).get("stop_reason") == "tool_use"
    if calls_tool:
        body = forwarder.update_blocks(body)[1]
    if not body:
        return "", False
    if live and body.startswith("[Gateway reply "):
        matched, resolved = consume_marked_replies(
            coordinates, (row.get("uuid"), body), accepted, session, no_reply, published,
            publish_single_human=calls_tool)
        if matched:
            return (resolved, True) if resolved else ("", False)
        human_accepted = accepted - session
        body = next((reply for sid in human_accepted if (reply := goal_reply_body(body, sid))), body)
    return body, True


def record_interim_reply(state, reply, published_steers=(), rest=None, publish=None):
    """Hand a complete reply that is not the turn's answer to the forwarder.

    `publish` is false for a correction reply the worker already published
    (steer_reply) or suppressed (a session-only marked block): the forwarder
    then passes it without posting it again. `rest` is the text after a marked
    reply: the forwarder posts it instead of the whole reply, so the text after
    the end marker is never lost.
    """
    source, text = reply
    item = {"source": source, "publish": True}
    if rest:
        item["text"] = rest
    elif publish is not None:
        item["publish"] = bool(publish)
    else:
        item["publish"] = not any(text.startswith(f"[Gateway reply {sid}]") for sid in published_steers)
    with (Path(state) / INTERIM_REPLIES).open("a") as stream:
        stream.write(json.dumps(item) + "\n")


def trim_interim_replies(state, transcript, start):
    """Forget all but the last verdicts, at the start of a turn (every one is
    about an earlier row) and only when the forwarder already read those rows."""
    path = Path(state) / INTERIM_REPLIES
    read, passed = forwarder_cursor(state)
    if read != transcript.name or passed < start or not path.exists():
        return
    kept = path.read_text().splitlines(keepends=True)
    if len(kept) >= 2 * INTERIM_REPLIES_KEPT:
        private_replace(path, "".join(kept[-INTERIM_REPLIES_KEPT:]))


def interim_replies(state):
    """source -> publish, for the replies recorded by record_interim_reply."""
    found = {}
    try:
        lines = (Path(state) / INTERIM_REPLIES).read_text().splitlines()
    except (FileNotFoundError, NotADirectoryError):
        return found
    for line in lines:
        try:
            item = json.loads(line)
        except ValueError:
            continue
        if isinstance(item, dict) and isinstance(item.get("source"), str):
            found[item["source"]] = item.get("publish") is True
    return found


def goal_reply_body(text, correction):
    marker = f"[Gateway reply {correction}]"
    if not text.startswith(marker + "\n"):
        return None
    answer = text[len(marker) + 1:]
    closing = f"[Gateway end reply {correction}]"
    lines = answer.splitlines(keepends=True)
    for index, line in enumerate(lines):
        if line.strip() == closing:
            return "".join(lines[:index]).strip() or None
    # The native result footer also ends the answer. Strip only a complete,
    # valid coverage object; later goal progress has its own audience.
    body, opening, tail = answer.partition("<daimon-result>")
    if opening:
        claim, closing_tag, _ = tail.partition("</daimon-result>")
        try:
            if closing_tag and isinstance(json.loads(claim), dict):
                return body.strip() or None
        except ValueError:
            pass
    return None


class GoalCorrectionReply:
    """Follow a human correction until Claude acknowledges continuing its goal."""
    def __init__(self):
        self.correction = None
        self.parents = set()
        self.answer = None
        self.feedback = None
        self.continuation = None
        self.tool = None

    def observe(self, row, native, condition, pending):
        if row.get("sessionId") != native or row.get("isSidechain"):
            return None
        uuid = row.get("uuid")
        if not cmw.canonical_uuid(uuid):
            return None
        prompt = prompt_of(row)
        if prompt:
            for sid in pending.values():
                if goal_guard.names_original(prompt, sid):
                    self.correction = sid
                    self.parents = {uuid}
                    self.answer = self.feedback = self.continuation = self.tool = None
                    return None
        parent = row.get("parentUuid")
        if parent not in self.parents:
            return None
        if len(self.parents) >= 2048:
            self.parents.clear()
            return None
        self.parents.add(uuid)
        if row.get("type") == "assistant":
            message = row.get("message") or {}
            request = row.get("requestId")
            reason = message.get("stop_reason")
            body = text_of(row).strip()
            if (self.answer and self.answer[2] == "tool_use" and self.answer[3] == request
                    and parent == self.answer[0] and reason == "tool_use"):
                calls = {part.get("id") for part in message.get("content", [])
                         if isinstance(part, dict) and part.get("type") == "tool_use" and part.get("id")}
                if calls:
                    self.tool = (uuid, calls)
                    return None
            self.answer = self.feedback = self.continuation = self.tool = None
            reply = goal_reply_body(body, self.correction)
            if request and reason in {"end_turn", "tool_use"} and reply and len(reply.encode()) <= 65536:
                self.answer = (uuid, reply, reason, request)
        elif self.tool and parent == self.tool[0] and row.get("type") == "user":
            results = (row.get("message") or {}).get("content", [])
            if isinstance(results, list) and any(
                    isinstance(part, dict) and part.get("type") == "tool_result"
                    and part.get("tool_use_id") in self.tool[1] and not part.get("is_error")
                    for part in results):
                return self.settle()
        elif (self.answer and self.answer[2] == "end_turn" and parent == self.answer[0]
              and row.get("type") == "user" and row.get("isMeta") is True
              and text_of(row).startswith("Stop hook feedback")):
            self.feedback = uuid
        elif self.feedback and parent == self.feedback and row.get("type") == "attachment":
            status = row.get("attachment") or {}
            if (status.get("type") == "goal_status" and status.get("met") is False
                    and not status.get("failed") and not status.get("sentinel")
                    and status.get("condition") == condition):
                self.continuation = uuid
        elif (self.continuation and parent == self.continuation and row.get("type") == "system"
              and row.get("subtype") == "stop_hook_summary" and row.get("preventedContinuation") is False):
            return self.settle()
        return None

    def settle(self):
        reply, text, _, _ = self.answer
        self.parents.clear()
        self.answer = self.feedback = self.continuation = self.tool = None
        return self.correction, reply, text


def correction_outcome(value, submitted, accepted):
    if value["phase"] == "interrupted" and set(submitted).difference(accepted):
        # The console cannot attest which queued pastes Escape discarded.
        return {"phase": "uncertain", "sessionId": value["sessionId"],
                "reason": "console_interrupted_with_corrections",
                "steerSubmitted": list(submitted)}
    if value["phase"] in ("completed", "interrupted", "uncertain"):
        return {**value, "steerSubmitted": list(submitted)}
    return value


def selected_config(profile, native, read_only=False):
    directory = profile.get("configurationDirectory")
    if "accountPoolFile" in profile:
        pool = account_pool.load_pool(profile["accountPoolFile"])
        with account_pool.closing(account_pool.database(pool, read_only=read_only)) as db:
            pin = db.execute("SELECT config FROM pins WHERE native=?", (native,)).fetchone()
        if pin is not None:
            directory = pin[0]
    return directory or str(Path(profile["home"]) / ".claude")


def retained_transcript_rows(path, native):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        before = os.fstat(stream.fileno())
        if not stat.S_ISREG(before.st_mode) or before.st_uid != os.getuid() or before.st_mode & 0o022:
            raise ValueError("Unsafe native transcript")
        offset = max(0, before.st_size - 16 * 1024 * 1024)
        stream.seek(offset)
        data = stream.read(before.st_size - offset)
        after = os.fstat(stream.fileno())
        if (before.st_size, before.st_mtime_ns) != (after.st_size, after.st_mtime_ns):
            raise ValueError("Native transcript changed during observation")
    if offset:
        _, _, data = data.partition(b"\n")
    data = data[:data.rfind(b"\n") + 1]
    for line in data.splitlines():
        row = json.loads(line)
        if row.get("sessionId") == native and not row.get("isSidechain"):
            yield row



def retained_unanswered_receipt(path, native, correction):
    """Prove the last native correction was ingested without a retained reply."""
    rows = list(retained_transcript_rows(path, native))
    selected = [index for index, row in enumerate(rows)
                if row.get("type") == "user" and goal_guard.names_original(prompt_of(row), correction)]
    if len(selected) != 1:
        raise ValueError("Expected one exact accepted console correction")
    index = selected[0]
    message = rows[index].get("uuid")
    later = rows[index + 1:]
    if (not cmw.canonical_uuid(message) or not any(row.get("type") == "api-request" for row in later)
            or any(row.get("type") in ("user", "assistant")
                   or row.get("subtype") in ("stop_hook_summary", "turn_duration") for row in later)):
        raise ValueError("The selected correction has a different native outcome")
    return {"inputId": correction, "sessionId": native, "rootId": message}



def native_code_mode(path, native):
    """Read Claude's actual REPL mode, without treating a profile as evidence."""
    journal = Journal(path)
    journal.offset = max(0, journal.offset - 16 * 1024 * 1024)
    mode = "unobserved"
    for row in journal.poll():
        if row.get("sessionId") != native or row.get("isSidechain"):
            continue
        if row.get("type") == "repl-mode" and isinstance(row.get("replMode"), bool):
            mode = "code_mode" if row["replMode"] else "ordinary"
        if (row.get("type") == "system" and row.get("subtype") == "informational"
                and isinstance(row.get("content"), str)
                and ("this session isn't using it" in row["content"]
                     or "It continues with the ordinary tools and stays out of" in row["content"])):
            mode = "ordinary"
    return mode



def subscription_limit(row, native):
    """Accept provider metadata from the selected transcript, never prompt text."""
    if (row.get("sessionId") != native or row.get("type") != "assistant"
            or row.get("isSidechain") or row.get("error") != "rate_limit"):
        return None
    message = row.get("message") or {}
    if message.get("model") != "<synthetic>":
        return {}
    # Prefer the typed provider limit the console records with its refusal.
    typed = native_quota_limit(row)
    if typed and "resets_at" in typed:
        return typed
    matched = QUOTA_NOTICE.fullmatch(text_of(row).strip())
    if matched is None:
        return {}
    limit = {"window": "five_hour" if matched.group(1) == "5-hour" else "seven_day"}
    try:
        observed = datetime.fromisoformat(row.get("timestamp", "").replace("Z", "+00:00"))
        if observed.utcoffset() is None:
            return limit
        _, reset = quota_text_reset(matched, observed.timestamp())
        if reset is not None:
            limit["resets_at"] = reset
    except (ValueError, TypeError, OverflowError):
        pass
    return limit



def turn_usage(rows, native):
    """Provider usage of this turn's native requests, as Gateway records it."""
    requests, last = {}, None
    for row in rows:
        message = row.get("message") if isinstance(row.get("message"), dict) else {}
        usage = message.get("usage")
        if (row.get("type") == "assistant" and row.get("sessionId") == native
                and isinstance(row.get("requestId"), str) and isinstance(usage, dict)):
            requests[row["requestId"]] = usage
            if cmw.canonical_uuid(row.get("uuid")):
                last = row["uuid"]
    if not requests or not last:
        return None
    totals = {"resultId": last}
    for field, key in USAGE_FIELDS:
        counts = [usage.get(key, 0) for usage in requests.values()]
        if not all(type(count) is int and count >= 0 for count in counts):
            return None
        totals[field] = sum(counts)
    return totals



def command_input(text, native_goal):
    text = text.strip()
    if native_goal:
        if text != "/goal" and not text.startswith("/goal "):
            raise ValueError("Invalid native goal command")
        text = " ".join(part.strip() for part in text.splitlines() if part.strip())
    if any(ord(char) < 32 or ord(char) == 127 for char in text):
        return None
    return text if text.startswith("/") else None



def native_goal_set(row, native, condition):
    item = row.get("attachment")
    return (row.get("sessionId") == native and not row.get("isSidechain")
            and row.get("type") == "attachment" and isinstance(item, dict)
            and item.get("type") == "goal_status" and item.get("sentinel") is True
            and item.get("met") is False and not item.get("failed")
            and item.get("condition") == condition)



def goal_continues_after_reply(state, row, answer):
    """answer -> Stop hook feedback -> unmet goal_status -> stop_hook_summary that continues.

    Returns True on the final link of that chain after the given answer.
    """
    parent = row.get("parentUuid")
    if (parent == answer and row.get("type") == "user" and row.get("isMeta") is True
            and text_of(row).startswith("Stop hook feedback")):
        state["feedback"] = row.get("uuid")
    elif state.get("feedback") and parent == state["feedback"] and row.get("type") == "attachment":
        status = row.get("attachment") or {}
        if (status.get("type") == "goal_status" and status.get("met") is False
                and not status.get("failed") and not status.get("sentinel")
                and isinstance(status.get("condition"), str)):
            state["goal"] = row.get("uuid")
    elif (state.get("goal") and parent == state["goal"] and row.get("type") == "system"
          and row.get("subtype") == "stop_hook_summary" and row.get("preventedContinuation") is False):
        return True
    return False


def completed_goal_status(row, condition):
    """A met native goal recorded after the answer.

    A goal turn requires its own condition. Any other turn can also end a goal
    set earlier in the session (an ordinary reply or a correction meets it);
    that met status then sits between the answer and its Stop receipt.
    """
    status = row.get("attachment") or {}
    return (row.get("type") == "attachment"
            and status.get("type") == "goal_status"
            and status.get("met") is True and not status.get("sentinel")
            and not status.get("failed") and isinstance(status.get("condition"), str)
            and (condition is None or status.get("condition") == condition))



def native_goal_cleared(row, native, condition):
    status = row.get("attachment") or {}
    return (row.get("sessionId") == native and not row.get("isSidechain")
            and row.get("type") == "attachment" and status.get("type") == "goal_status"
            and status.get("sentinel") is True and status.get("met") is True
            and not status.get("failed") and status.get("condition") == condition
            and cmw.canonical_uuid(row.get("uuid")))



def full_reply(text, start):
    """Keep a reply longer than one Gateway message whole in the turn's files."""
    encoded = text.encode("utf-8")
    if len(encoded) <= REPLY_LIMIT:
        return {"text": text}
    directory = start.get("outputDirectory")
    suffix = "\n\n(Respuesta parcial. Se alcanzó el límite de entrega.)"
    attached = False
    if isinstance(directory, str) and Path(directory).is_dir():
        try:
            with (Path(directory) / FULL_REPLY_NAME).open("xb") as attachment:
                attachment.write(encoded)
            suffix = f"\n\n(Respuesta completa en {FULL_REPLY_NAME}.)"
            attached = True
        except OSError:
            pass
    preview = encoded[:REPLY_LIMIT - len(suffix.encode("utf-8"))]
    reply = {"text": preview.decode("utf-8", errors="ignore").rstrip() + suffix}
    if not attached and len(encoded) <= COMPLETE_TEXT_LIMIT:
        complete = dict(reply, completeText=text)
        if len(json.dumps(complete, ensure_ascii=False).encode("utf-8")) <= REPLY_FIELDS_LIMIT:
            return complete
    return reply



def settled_console_reply(terminal_at, now, submitted, answered):
    return (terminal_at is not None and now - terminal_at >= 3
            and set(submitted).issubset(answered))



def account_scope(scope, account):
    """The native scope of a pooled session: the profile scope bound to its slot."""
    bound = [scope, account["email"], account["configurationDirectory"], account["binary"]]
    return hashlib.sha256(json.dumps(bound).encode()).hexdigest()


def matches_previous_handoff(pool, profile, scope, native, pinned, previous_scope):
    """A pool move can commit before Gateway receives the successor's scope."""
    if account_pool.console_handoff_matches(pool, native, scope, previous_scope, pinned):
        return True
    accounts = {row["slot"]: row for row in account_pool.named(pool)["accounts"]}
    with account_pool.closing(account_pool.database(pool)) as db:
        transition = db.execute(
            "SELECT origin,target FROM transitions WHERE native=? ORDER BY id DESC LIMIT 1", (native,)
        ).fetchone()
    if transition is None or transition[1] != pinned["slot"]:
        return False
    origin = accounts.get(transition[0])
    if origin is None or previous_scope != account_scope(scope, {**origin, "binary": pinned["binary"]}):
        return False
    try:
        _, source, _ = account_pool.transcript_paths(
            account_pool.config_root(origin["configurationDirectory"], profile["home"]),
            profile["workspace"], native)
        _, target, _ = account_pool.transcript_paths(
            account_pool.config_root(pinned["configurationDirectory"], profile["home"]),
            profile["workspace"], native)
        if (source.resolve(strict=True) != source or target.resolve(strict=True) != target
                or not account_pool.owned_regular(source) or not account_pool.owned_regular(target)):
            return False
        size = source.stat().st_size
        return target.stat().st_size >= size and account_pool.digest(source) == account_pool.digest(target, size)
    except OSError:
        return False


SUBAGENT_ACTIVE_SECONDS = 600


def active_subagents(profile, native, now=None):
    """Subagent transcripts of this session written recently: they spend the same account."""
    try:
        config = selected_config(profile, native)
        folder = cmw.workspace_transcript(config, profile["workspace"], native).with_suffix("") / "subagents"
        now = time.time() if now is None else now
        return sum(1 for path in folder.iterdir()
                   if AGENT_FILE.fullmatch(path.name) and not path.is_symlink()
                   and now - path.stat().st_mtime <= SUBAGENT_ACTIVE_SECONDS)
    except (OSError, ValueError, KeyError, sqlite3.Error):
        return 0


def proven_scope(pool, native, scope, origin):
    """The persisted proof of the retained scope (account_pool.scope_proof); unreadable state proves nothing."""
    try:
        return account_pool.scope_proof(pool, native, scope, origin)
    except (OSError, ValueError, KeyError, sqlite3.Error):
        return None


def move_blocked(pool, native, reason):
    """A needed move refused by the console: bounded, alerted past the bound."""
    try:
        return account_pool.move_blocked(pool, native, reason)
    except (OSError, ValueError, KeyError, sqlite3.Error):
        # Alert accounting must not change the refusal itself.
        return None


def pooled_account(pool, profile, scope, prior, native, console, *, allow_handoff=True, human_original=None):
    """Select this turn's subscription slot; return (member, scope, moved).

    A move reports the scope Gateway retained as the previous one. Where that
    is already the scope the session now runs under (it returns to the slot
    Gateway last saw, after a move Gateway never received), nothing moved for
    Gateway: from = to is no transition, so none is reported."""
    member, bound, moved = select_pooled_account(pool, profile, scope, prior, native, console,
                                                 allow_handoff=allow_handoff, human_original=human_original)
    if moved and prior and prior.get("scope") == bound:
        member = {key: value for key, value in member.items() if key != "previousScope"}
        moved = False
    return member, bound, moved


def select_pooled_account(pool, profile, scope, prior, native, console, *, allow_handoff=True,
                          human_original=None):
    """Select this turn's subscription slot; return (member, scope, moved).

    With failover on, a resumed session whose pinned slot is limited, expired
    or logged out is offered another slot. As in the SDK worker, the move
    commits only after Gateway's retained scope is proven to belong to the
    pinned slot. The resident console still runs on the pinned slot, so it is
    stopped before the broker copies the transcript; the turn then restarts
    the console on the new slot and resumes the same native session.
    """
    agents = active_subagents(profile, native) if prior else 0
    member = account_pool.select_account(
        pool, home=profile["home"], workspace=profile["workspace"], native=native,
        resumed=bool(prior), scope=prior.get("scope") if prior else None,
        original={"email": profile["subscriptionEmail"],
                  "binary": profile["binary"], "configurationDirectory": profile.get("configurationDirectory")},
        allowHandoff=allow_handoff, activeAgents=agents,
        # Gateway's turn marker arms the pool breaker: a human original clears it,
        # an automatic turn of a runaway session is held instead of moved.
        humanOriginal=human_original,
        # An arbiter console starts on a slot no other session is using (no move on resume: it would restart).
        separate=profile.get("separateSeat") is True,
    )
    if "reason" in member and "handoff" in member and prior and allow_handoff:
        origin, target = member["handoff"]["from"], member["handoff"]["to"]
        # A pre-pool session kept the profile scope; a pooled one is bound to its slot.
        # A scope recorded by a completed turn on the pinned slot (or, for a
        # session without one, the scope its last move stored) proves the move
        # without recomputing it from today's profile or Claude binary.
        if (prior.get("scope") not in (scope, account_scope(scope, origin))
                and not proven_scope(pool, native, prior.get("scope"), origin)
                and not matches_previous_handoff(pool, profile, scope, native, origin, prior.get("scope"))):
            if member["handoff"].get("reason") == "headroom":
                # An early move is optional and its origin is usable: run the
                # turn there, as when the move cannot commit for other reasons.
                return origin, scope, False
            return {"reason": "claude_pinned_subscription_scope_unavailable"}, scope, False
        if console.running_session() not in (None, native):
            return {"reason": "console_writer_busy"}, scope, False
        decided = member["handoff"].get("decision")
        transfer = None
        if decided is not None:
            # The move is journaled before the writer retires (menu, countdown,
            # stop), so a crash at any later step is visible and the next
            # decision starts again from what the pin and transcripts show.
            transfer = account_pool.begin_transfer(pool, native=native, decision=decided,
                                                   origin=origin["slot"], target=target["slot"])
            if transfer is None:
                return {"reason": "claude_pool_decision_changed"}, scope, False

        def kept(value, reason):
            if transfer is not None:
                account_pool.transfer_step(pool, transfer, "refused", reason)
            return value, scope, False
        if quota_menu(console.screen()) and not dismiss_quota_menu(console):
            if member["handoff"].get("reason") == "headroom":
                return kept(origin, "console_quota_menu")
            return kept({"reason": "console_quota_menu"}, "console_quota_menu")
        footer = idle_quota_footer(console.screen())
        if (footer or console.working()) and not release_quota_retry(console, native):
            if member["handoff"].get("reason") == "headroom":
                return kept(origin, "console_writer_busy")
            move_blocked(pool, native, "console_writer_busy")
            return kept({"reason": "console_writer_busy"}, "console_writer_busy")
        # Whatever the reason for the move, never stop a console someone or
        # something still uses: a typed draft, a running tool, background
        # work, an attached client or active subagents.
        busy = console_in_use(console, profile, native, profile["workspace"])
        # A background shell is not treated as idle: the screen shows it is
        # running, not whether it waits for input or still writes, and a
        # stopped console would kill it. The wait is bounded by an alert.
        if busy:
            if member["handoff"].get("reason") == "headroom":
                return kept(origin, busy)
            move_blocked(pool, native, busy)
            return kept({"reason": busy}, busy)
        if member["handoff"].get("reason") == "headroom":
            agents = active_subagents(profile, native)
        # The writer must be observed gone before anything is exported, the
        # same check as a workspace move; otherwise nothing moves.
        if not console.stop_observed(native):
            move_blocked(pool, native, "console_stop_unconfirmed")
            return kept({"reason": "console_stop_unconfirmed"}, "console_stop_unconfirmed")
        if transfer is not None:
            account_pool.transfer_step(pool, transfer, "writer_retired")
        moved = account_pool.hand_off(pool, home=profile["home"], workspace=profile["workspace"],
                                      native=native, origin=origin["email"], target=target["email"],
                                      console_scopes=(scope, prior["scope"]),
                                      reason=member["handoff"].get("reason", "quota"), activeAgents=agents,
                                      decision=decided, transfer=transfer, writerGone=True)
        if "reason" in moved:
            if member["handoff"].get("reason") == "headroom":
                return origin, scope, False
            return moved, scope, False
        return moved, account_scope(scope, moved), True
    if "reason" in member:
        return member, scope, False
    if (prior and allow_handoff and member.get("previousScope") is None
            and prior.get("scope") not in (scope, account_scope(scope, member))
            and matches_previous_handoff(pool, profile, scope, native, member, prior.get("scope"))):
        member = {**member, "previousScope": prior["scope"]}
    if not prior or member.get("previousScope") is not None:
        scope = account_scope(scope, member)
    return member, scope, member.get("previousScope") is not None


def main(path):
    profile, scope = load_profile(path)
    start = cmw.frame(10)
    if not all(cmw.canonical_uuid(start.get(k)) for k in ("inputId", "sessionId", "freshNativeSessionId")):
        raise ValueError("Missing exact Gateway coordinates")
    coordinates = {k: start[k] for k in ("schema", "inputId", "sessionId")}
    if start["schema"] != SCHEMA or start.get("type") != "start":
        raise ValueError("Unexpected worker schema")

    def outcome(value):
        cmw.send(coordinates, "outcome", outcome=value)

    acknowledgement = start.get("handoffAcknowledgement") is True
    if "handoffAcknowledgement" in start and (
        not acknowledgement or start.get("humanOriginal") is not False
        or start.get("routedHuman") is not True or start.get("routedHostAccess") is not True
        or "controller" in start or "nativeGoalCommand" in start or start.get("attachments")
        or start.get("resumeAlternates") and not start.get("resume")
        or start.get("workspace") != profile["workspace"]
    ):
        outcome({"phase": "not_submitted", "reason": "console_acknowledgement_input_not_supported"})
        return

    try:
        cmw.continuity_seed(start)
    except ValueError:
        outcome({"phase": "not_submitted", "reason": "console_continuity_seed_invalid"})
        return
    if start.get("topicId") != profile["topicId"]:
        # Gateway selects and names a console by its session ID.
        outcome({"phase": "not_submitted", "reason": "console_topic_mismatch"})
        return

    adopted = None
    if "workspace" in start and start["workspace"] != profile["workspace"]:
        relocation = start.get("relocation")
        # A committed move whose console profile still names the previous
        # directory: the profile follows under this turn's writer lease.
        if (acknowledgement or not isinstance(relocation, dict) or relocation.get("from") != profile["workspace"]
                or not isinstance(start["workspace"], str) or not os.path.isabs(start["workspace"])
                or not os.path.isdir(start["workspace"])):
            outcome({"phase": "not_submitted", "reason": "console_workspace_mismatch"})
            return
        adopted = start["workspace"]

    text = start.get("text")
    selection = start.get("selection") if isinstance(start.get("selection"), dict) else {}
    profile["model"] = selection.get("model", profile["model"])
    if selection.get("effort"):
        profile["effort"] = selection["effort"]
    if (start.get("topicId") != profile["topicId"]
            or start.get("body") != profile["body"] or not isinstance(text, str)
            or (not text.strip() and not start.get("attachments")) or len(text.encode()) > 16 * 1024):
        outcome({"phase": "not_submitted", "reason": "console_input_not_supported"})
        return
    console = Console(profile["topicId"])
    fd = os.open(console.state / "writer.lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "a") as lease:
        try:
            fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            outcome({"phase": "not_submitted", "reason": "console_writer_busy"})
            return
        if adopted is not None:
            try:
                selected_by_topic(path, profile["topicId"])
                select_profile_workspace(path, profile["workspace"], adopted)
            except (OSError, ValueError):
                outcome({"phase": "not_submitted", "reason": "console_workspace_mismatch"})
                return
            profile["workspace"] = adopted
        pool = None
        prior = start.get("resume")
        native = prior["sessionId"] if prior else start["freshNativeSessionId"]
        if "accountPoolFile" in profile:
            pool = account_pool.load_pool(profile["accountPoolFile"])
            # A workspace relocation moves history inside one slot; it never
            # combines with a slot move, as in the SDK worker.
            member, scope, moved = pooled_account(pool, profile, scope, prior, native, console,
                                                  allow_handoff=not acknowledgement and "relocation" not in start,
                                                  human_original=start.get("humanOriginal") is True)
            if "reason" in member:
                refused = {"phase": "not_submitted", "reason": member["reason"]}
                if "resetsAt" in member:
                    refused["nextAccountReset"] = member["resetsAt"]
                return outcome(refused)
            # The scope this turn submits (run_turn keeps Gateway's retained
            # scope unless the account moved); persisted once the turn completes.
            turn_scope = prior["scope"] if prior and isinstance(prior.get("scope"), str) and not moved else scope
            pooled_slot = (member["email"], member["configurationDirectory"])
            profile.update(binary=member["binary"], subscriptionEmail=member["email"])
            profile["configurationDirectory"] = member["configurationDirectory"]
            start = dict(start, resumeAlternates=[], ownerAccountContinuation=moved)
            if moved and not member.get("handedOff") and console.running_session() == native:
                transcript = cmw.workspace_transcript(
                    profile.get("configurationDirectory") or str(Path(profile["home"]) / ".claude"),
                    profile["workspace"], native)
                try:
                    same_account = (console.state / "transcript-path").read_text() == str(transcript)
                except FileNotFoundError:
                    same_account = False
                if not same_account and console.working():
                    return outcome({"phase": "not_submitted", "reason": "console_writer_busy"})
                start["accountRestart"] = not same_account
        elif prior and "relocation" not in start:
            adoption = adopt_proxy_route(console, profile, native)
            if adoption is not None:
                return outcome({"phase": "not_submitted", "reason": adoption})
        config = profile.get("configurationDirectory") or str(Path(profile["home"]) / ".claude")
        env = dict(cmw.launcher.environment(code_mode_requested(profile),
                                            profile.get("configurationDirectory")), HOME=profile["home"],
                   **seat_proxy_environment(profile))
        # The owner's tools are available as in an interactive login.
        env["PATH"] = f"{profile['home']}/.local/bin:/usr/local/bin:/usr/bin:/bin"

        # The shared-workspace lease is on unless the profile opts out. A busy
        # workspace queues the turn: a human or host-access original commits
        # and waits before reaching the console; other routed work waits within
        # the preparation deadline.
        global PENDING_WORKSPACE_LEASE
        if workspace_lease_requested(profile) and not acknowledgement:
            if workspace_available(console, profile["workspace"]) is None:
                if start.get("humanOriginal") is True or start.get("routedHostAccess") is True:
                    PENDING_WORKSPACE_LEASE = (console, profile["workspace"])
                elif await_workspace(console, profile["workspace"], LEASE_PRECOMMIT_SECONDS) is None:
                    outcome({"phase": "not_submitted", "reason": "console_workspace_busy"})
                    return

        def pooled_outcome(value):
            if pool is not None and value.get("phase") == "subscription_limited":
                try:
                    account_pool.record_limit(pool, native, value["limit"].get("resets_at"))
                except (OSError, sqlite3.Error):
                    # Quota accounting must not suppress the native outcome.
                    pass
            if pool is not None and value.get("phase") == "completed":
                try:
                    account_pool.record_session_scope(pool, native, turn_scope, *pooled_slot)
                except (OSError, ValueError, KeyError, sqlite3.Error):
                    pass
            outcome(value)

        run_turn(profile, scope, config, env, start, coordinates, pooled_outcome, console, acknowledgement, lease.fileno())


CONSOLE_TOPICS = Path.home() / ".config/dm-claude-console/topics.json"
SETTLE_SCHEMA = "daimon-gateway.claude-workspace-settle/v1"


def transcript_configs(profile, native, first=None):
    """Every Claude configuration directory that can hold this native session.

    The directory serving the session comes first, then each pool slot (a
    session moved between slots keeps a copy in each), the profile's own and
    the default one. Paths are deduplicated in that order."""
    found = [first] if first else []
    if native and (first is None or "accountPoolFile" in profile):
        found.append(selected_config(profile, native))
    if "accountPoolFile" in profile:
        pool = account_pool.load_pool(profile["accountPoolFile"])
        found.extend(account["configurationDirectory"] for account in pool["accounts"]
                     if account.get("configurationDirectory"))
    if profile.get("configurationDirectory"):
        found.append(profile["configurationDirectory"])
    if profile.get("home"):
        found.append(str(Path(profile["home"]) / ".claude"))
    ordered, seen = [], set()
    for directory in found:
        real = os.path.realpath(directory)
        if real not in seen:
            seen.add(real)
            ordered.append(os.path.normpath(directory))
    return ordered


def proxy_route_origin(console, profile, native):
    """The configuration root this session's history still lives in, when a
    seat-proxied profile names another directory (a console moved onto the
    seat proxy), or None.

    The console records the transcript it last ran; when that file is not the
    one in the profile's own directory, the session has not been adopted yet.
    """
    if "seatProxy" not in profile:
        return None
    try:
        recorded = Path((console.state / "transcript-path").read_text().strip())
    except OSError:
        return None
    expected = Path(cmw.workspace_transcript(profile["configurationDirectory"], profile["workspace"], native))
    if recorded == expected or recorded.name != f"{native}.jsonl" or not recorded.is_file():
        return None
    return recorded.parents[2]


def adopt_proxy_route(console, profile, native):
    """Move one resident session onto the seat proxy, once, without losing work.

    A console still running on its former slot keeps that route while it is
    in use (this turn reads the former directory), so no turn or subagent is
    cut. Once idle it stops, its history is copied into the body's own
    directory (only onto an earlier prefix of the same transcript) and the
    next start resumes the same native session through the proxy. From then
    on seat changes happen per request in the proxy and never restart it.
    Returns None, or a not_submitted reason.
    """
    origin = proxy_route_origin(console, profile, native)
    if origin is None:
        return None
    if console.running_session() == native and console_in_use(console, profile, native, profile["workspace"]):
        profile["configurationDirectory"] = str(origin)
        return None
    # Stopped and observed gone before its history is copied (a stop that
    # could not be observed used to be taken for done here).
    if not observed_stop(console, native):
        return "console_stop_unconfirmed"
    target = Path(profile["configurationDirectory"])
    try:
        account_pool.export_session(origin, target, profile["workspace"], native)
    except (OSError, ValueError, account_pool.HistoryConflict):
        return "claude_continuation_history_unverified"
    # The forwarder continues from its cursor in the adopted copy, so no
    # reply already published is published again.
    follow_moved_transcript(console, cmw.workspace_transcript(str(origin), profile["workspace"], native),
                            cmw.workspace_transcript(str(target), profile["workspace"], native))
    return None


def pinned_slot(profile, native):
    """The configuration directory and binary that serve this native session."""
    binary = profile["binary"]
    if "accountPoolFile" in profile:
        pool = account_pool.load_pool(profile["accountPoolFile"])
        with account_pool.closing(account_pool.database(pool)) as db:
            pin = db.execute("SELECT binary FROM pins WHERE native=?", (native,)).fetchone()
        if pin is not None and pin[0]:
            binary = pin[0]
    # The same directory every console turn and receipt reads for this session.
    return selected_config(profile, native), binary


def selected_by_topic(path, topic):
    """The owner's console selection names this profile for this topic only."""
    selection = json.loads(cmw.private_bytes(CONSOLE_TOPICS))
    target = os.path.normpath(str(path))
    names = sorted(key for key, value in selection.items()
                   if isinstance(value, str) and os.path.normpath(value) == target)
    if names != [topic]:
        raise ValueError("The console profile is not selected for exactly this topic")


def select_profile_workspace(path, source, workspace):
    """Name the new workspace in the console profile, keeping every other field."""
    value = json.loads(cmw.private_bytes(path))
    if value["workspace"] == workspace:
        return "unchanged"
    if value["workspace"] != source:
        raise ValueError("The console profile names another workspace")
    value["workspace"] = workspace
    path = Path(path)
    temporary = path.with_name(f".{path.name}.{os.getpid()}.settle")
    fd = os.open(temporary, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o600)
    try:
        with os.fdopen(fd, "w") as out:
            out.write(json.dumps(value, indent=2) + "\n")
            out.flush()
            os.fsync(out.fileno())
        os.replace(temporary, path)
    except BaseException:
        temporary.unlink(missing_ok=True)
        raise
    return "selected"


def follow_moved_transcript(console, before, after):
    """Point the forwarder's transcript and cursor at the moved file.

    The file keeps its inode and bytes, so the cursor offset stays exact: no
    reply is forwarded twice and none is skipped. Only state naming the
    previous path changes. Run it only while no forwarder runs: the cursor is
    written before the transcript path a forwarder reloads on."""
    cursor = console.state / "forwarder-cursor"
    try:
        saved = json.loads(cursor.read_text())
    except (FileNotFoundError, ValueError):
        saved = None
    if isinstance(saved, dict) and saved.get("path") == str(before):
        saved["path"] = str(after)
        private_replace(cursor, json.dumps(saved))
    path = console.state / "transcript-path"
    try:
        if path.read_text().strip() == str(before):
            private_replace(path, str(after))
    except FileNotFoundError:
        pass


def private_replace(path, text):
    """Replace a private state file atomically, never readable by others."""
    temporary = path.with_name(f".{path.name}.{os.getpid()}.settle")
    fd = os.open(temporary, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o600)
    try:
        with os.fdopen(fd, "w") as out:
            out.write(text)
        os.replace(temporary, path)
    except BaseException:
        temporary.unlink(missing_ok=True)
        raise


def restart_resident(profile, console, native, launched):
    """Start the console again on the same native session in its new workspace.

    It carries the system prompt options the stopped console was started
    with, so it keeps the same standing identity until a Gateway turn selects
    another one. Nothing is typed into it."""
    config, binary = pinned_slot(profile, native)
    profile = dict(profile, binary=binary, configurationDirectory=config)
    workspace = profile["workspace"]
    if not cmw.workspace_transcript(config, workspace, native).is_file():
        raise ValueError("No transcript to resume in the new workspace")
    code_mode = session_code_mode(profile, cmw.workspace_transcript(config, workspace, native), native)
    env = dict(cmw.launcher.environment(code_mode, config), HOME=profile["home"])
    env["PATH"] = f"{profile['home']}/.local/bin:/usr/local/bin:/usr/bin:/bin"
    options = [part for flag in SYSTEM_PROMPT_FLAGS if flag in launched for part in (flag, launched[flag])]
    trust_workspace(config, workspace)
    launch = launch_command(profile, native, True, console.state, {}, options=options)
    console.start(launch, workspace, env)
    try:
        console.ready(code_mode=code_mode)
    except ValueError:
        console.stop()
        raise
    console.session_file().write_text(native)
    (console.state / "workspace").write_text(workspace)
    ensure_forwarder(console, profile)


def console_in_use(console, profile, native, source):
    """Why a resident console must not be stopped now, or None.

    A native turn, a dialog, text in the composer (a person typing), an
    attached client or recently active subagents all mean someone or
    something still uses it."""
    # A stopped console (no tmux server) is not in use: its empty screen must
    # not read as "not idle" and block a seat move or relocation.
    alive = getattr(console, "server_alive", None)
    if alive is not None and not alive():
        return None
    screen = console.screen()
    if (console.working() or blocking_dialog(screen) or not empty_composer(screen)
            or background_work(screen)):
        return "console_not_idle"
    tmux = getattr(console, "tmux", None)
    if tmux is not None and tmux("list-clients", check=False, capture=True).stdout.strip():
        return "console_client_attached"
    if native and active_subagents(dict(profile, workspace=source), native):
        return "console_subagents_active"
    return None


def settle_request(request):
    keys = set(request) if isinstance(request, dict) else set()
    if not {"topicId", "workspace"} <= keys <= {"topicId", "workspace", "from", "sessionId"}:
        raise ValueError("Invalid workspace settle request")
    for key in ("workspace", "from"):
        if key in request and (not isinstance(request[key], str) or not os.path.isabs(request[key])
                               or "\0" in request[key] or len(request[key].encode()) > 4096):
            raise ValueError("Workspace settle paths must be absolute")
    if "sessionId" in request and not cmw.canonical_uuid(request["sessionId"]):
        raise ValueError("Select the exact native session")
    if request.get("from") == request["workspace"]:
        raise ValueError("The previous workspace is the new one")
    return request


class SettleInvalid(ValueError):
    """The settle request or selection is invalid; nothing was changed."""


def history_moved(profile, native, source, workspace):
    """Whether some of NATIVE's history already left SOURCE for WORKSPACE, so
    the old directory can no longer serve it alone. This is what a settle's
    `effects` reports on a refusal: Gateway keeps abort fenced while it is
    true. For each configuration directory that can hold the session:
    - the transcript is in WORKSPACE and gone from SOURCE (moved), or both
      names are the same file or hold identical bytes (a crash between the
      link and the unlink): moved;
    - the session directory (subagents) is in WORKSPACE and gone from SOURCE:
      moved (it is renamed whole);
    - anything unreadable: unsure, so moved.
    A copy in WORKSPACE that differs from the one SOURCE still holds was not
    moved by anyone here (an old unrelated copy): it does not count."""
    try:
        configs = transcript_configs(profile, native)
    except Exception:  # noqa: BLE001 - unreadable pool: unsure
        return True

    def present(path):
        try:
            return os.lstat(path)
        except FileNotFoundError:
            return None
    try:
        for config in configs:
            new_file = cmw.workspace_transcript(config, workspace, native)
            old_file = cmw.workspace_transcript(config, source, native)
            new, old = present(new_file), present(old_file)
            if new is not None:
                if old is None or (new.st_dev, new.st_ino) == (old.st_dev, old.st_ino):
                    return True
                if (new.st_size == old.st_size
                        and Path(new_file).read_bytes() == Path(old_file).read_bytes()):
                    return True
            if present(new_file.with_suffix("")) is not None and present(old_file.with_suffix("")) is None:
                return True
    except OSError:
        return True
    return False


def settle_effects(path, request):
    """`effects` of a settle that did not complete, from the files rather
    than from this attempt (an earlier attempt may have crashed mid-move)."""
    try:
        profile, _ = load_profile(path)
        workspace, native = request["workspace"], request.get("sessionId")
        source = request.get("from") or profile["workspace"]
    except Exception:  # noqa: BLE001 - nothing readable to look at: unsure
        return True
    if native is None:
        # No native session: no history of one can be anywhere.
        return False
    if not (isinstance(native, str) and cmw.canonical_uuid(native) and isinstance(workspace, str)
            and os.path.isabs(workspace) and isinstance(source, str) and os.path.isabs(source)
            and source != workspace):
        return True
    return history_moved(profile, native, source, workspace)


def settle_workspace(path, request):
    try:
        return _settle_workspace(path, request)
    except SettleInvalid as error:
        return {"schema": SETTLE_SCHEMA, "settled": False, "reason": "settle_selection_invalid",
                "detail": str(error), "effects": settle_effects(path, request)}


def _settle_workspace(path, request):
    """Bring a resident console to the topic's committed workspace.

    Gateway calls this for an idle topic after it committed the directory.
    Under the same writer lease every console turn takes, it names the new
    workspace in the console profile, stops a console still started in the
    previous one, relocates the native transcript in every configuration
    directory that holds it and, when the console was resident on that
    session, starts it again there. It never types into the console."""
    try:
        profile, _ = load_profile(path)
        request = settle_request(request)
        topic = profile["topicId"]
        if request["topicId"] != topic:
            raise ValueError("Workspace settle names another topic")
        selected_by_topic(path, topic)
        workspace = request["workspace"]
        if not os.path.isdir(workspace):
            raise ValueError("The new workspace is not a directory")
    except (OSError, ValueError, KeyError) as error:
        raise SettleInvalid(str(error) or type(error).__name__) from error
    native = request.get("sessionId")

    def refused(reason, **detail):
        # This attempt changed nothing, but an earlier one may have crashed
        # after moving a copy: `effects` says what the files show.
        return {"schema": SETTLE_SCHEMA, "settled": False, "reason": reason,
                "effects": settle_effects(path, request), **detail}

    console = Console(topic)
    fd = os.open(console.state / "writer.lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "a") as lease:
        try:
            fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return refused("console_writer_busy")
        recorded = console_workspace(console)
        alive = console.server_alive()
        # The directory a console was last started in matters only while it runs.
        sources = {request.get("from"), profile["workspace"], recorded if alive else None} - {None, workspace}
        if len(sources) > 1:
            return refused("console_workspace_source_ambiguous", sources=sorted(sources))
        source = next(iter(sources), None)
        try:
            marker = (console.state / "turn-active").read_text().strip() or None
        except FileNotFoundError:
            marker = None
        # Only a console started in another directory is stopped; one already
        # in the new workspace keeps running.
        stale = alive and source is not None and recorded != workspace
        if stale:
            if marker is not None:
                return refused("console_turn_active", turnMarker=marker)
            busy = console_in_use(console, profile, native, source or workspace)
            if busy:
                return refused(busy)
        resident = bool(alive and native and console.running_session() == native)
        launched = console.launched_system_options() if resident else None
        configs = transcript_configs(profile, native) if native and source else []
        try:
            if configs:
                cmw.check_relocation(configs[0], source, workspace, native)
        except cmw.RelocationConflict:
            return refused("claude_workspace_relocation_conflict")
        stopped = False
        if stale:
            stopped = True
            if not observed_stop(console, native):
                # A surviving writer would keep appending to the moved file.
                return refused("console_stop_unconfirmed")
        # The transcript moves before the profile names the new workspace: a
        # retry after a crash in between finds it already moved.
        try:
            moved = relocate_history(console, configs, source, workspace, native) if configs else []
        except WriterNotObserved:
            # tmux silent with a live unit or process, or a console that
            # survived its stop: nothing moved.
            return refused("console_stop_unconfirmed")
        if configs and not console.server_alive():
            follow_moved_transcript(console, cmw.workspace_transcript(configs[0], source, native),
                                    cmw.workspace_transcript(configs[0], workspace, native))
        selected = (select_profile_workspace(path, source, workspace)
                    if profile["workspace"] != workspace else "unchanged")
        profile["workspace"] = workspace
        if not console.server_alive():
            # Nothing runs in the previous directory any more.
            (console.state / "workspace").write_text(workspace)
        restarted = None
        if stopped and resident and not launched:
            # Without a readback of its identity the next Gateway turn starts it.
            restarted = False
        elif stopped and resident:
            try:
                restart_resident(profile, console, native, launched or {})
                restarted = True
            except (OSError, ValueError, subprocess.SubprocessError) as error:
                # The next Gateway turn starts the console on the same session.
                record_startup_failure(console, error)
                restarted = False
        present = None
        if native:
            pinned, _ = pinned_slot(profile, native)
            present = cmw.workspace_transcript(pinned, workspace, native).is_file()
        return {"schema": SETTLE_SCHEMA, "settled": True, "effects": True, "topicId": topic, "workspace": workspace,
                "from": source, "sessionId": native, "profile": selected, "consoleStopped": stopped,
                "restarted": restarted,
                "identityCarried": (bool(launched) if restarted else None),
                "transcripts": [{"config": config, "result": result} for config, result in moved],
                "transcriptInWorkspace": present, "turnMarker": marker}


def record_startup_failure(console, error):
    """Keep the startup fault class and line for the operator, privately and per topic."""
    try:
        frame = traceback.extract_tb(error.__traceback__)[-1] if error.__traceback__ else None
        detail = {"at": int(time.time()), "error": type(error).__name__,
                  "where": f"{Path(frame.filename).name}:{frame.lineno}" if frame else None}
        path = console.state / "startup-failure.json"
        fd = os.open(path, os.O_CREAT | os.O_TRUNC | os.O_WRONLY | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "w") as out:
            out.write(json.dumps(detail) + "\n")
    except Exception:  # noqa: BLE001 - diagnostics never change the outcome
        pass


def console_workspace(console):
    """The workspace the resident console was started in, when recorded."""
    try:
        return (console.state / "workspace").read_text()
    except FileNotFoundError:
        return None


def run_turn(profile, scope, config, env, start, coordinates, send_outcome, console, acknowledgement, writer_fd):
    submitted_steers = []
    accepted_steers = set()
    # Enter was pressed, but the write is not confirmed: only the transcript tells.
    unconfirmed_steers = set()
    published_steers = set()
    released_steers = set()
    # Session-authored inputs steered into the turn: never published as the
    # human's answer. Cross-topic session_requests may still use live
    # steer_reply (routed internally to the caller); session_context inputs
    # (session_result, claude_goal, etc.) are also in no_reply_steers and get
    # no reply markers or steer_reply.
    session_steers = set()
    no_reply_steers = set()
    correction_reply = GoalCorrectionReply()
    answered_steers = []
    turn_rows = []
    replies = CompleteReplies()
    final_answer_id = None

    def outcome(value):
        if replies.candidate and value["phase"] == "completed" and replies.candidate[0] != final_answer_id:
            # A turn answered with something else (a local command's output):
            # its last complete reply is not the answer either. Other outcomes
            # keep it for Gateway's terminal-receipt recovery.
            record_interim_reply(console.state, replies.candidate, published_steers)
        if submitted_control is not None:
            cmw.send(coordinates, "goal_control_result", operationId=submitted_control[0],
                     phase="uncertain")
        if value["phase"] == "completed" and answered_steers:
            cmw.send(coordinates, "steer_result", ids=answered_steers, text=None)
        if value["phase"] in USAGE_PHASES and value.get("sessionId") == native:
            usage = turn_usage(turn_rows, native)
            if usage:
                value = dict(value, sessionUsage=usage)
        send_outcome(correction_outcome(value, submitted_steers, accepted_steers))

    submitted_control = None
    text = start["text"]
    workspace = profile["workspace"]
    selected = [start.get("resume"), *start.get("resumeAlternates", [])]
    try:
        relocation = cmw.selected_relocation(start, workspace)
    except ValueError:
        outcome({"phase": "not_submitted", "reason": "console_relocation_not_supported"})
        return
    restart = False
    if relocation and any(item and item.get("sessionId") == relocation["sessionId"] for item in selected):
        # A resident console still started in the previous directory is the
        # only other writer of this transcript; close it before the move.
        if console.server_alive() and console_workspace(console) != workspace:
            if acknowledgement:
                outcome({"phase": "not_submitted", "reason": "console_acknowledgement_resident_writer_present"})
                return
            # The same idle checks as an owner settle: a person typing or
            # attached, a dialog or running subagents keep the console. The
            # input is retained and delivered once the console is free.
            if console_in_use(console, profile, relocation["sessionId"], relocation["from"]):
                outcome({"phase": "not_submitted", "reason": "console_writer_busy"})
                return
            console.stop()
            restart = True
        try:
            relocate_history(console, transcript_configs(profile, relocation["sessionId"], first=config),
                             relocation["from"], workspace, relocation["sessionId"])
            if not console.server_alive():
                follow_moved_transcript(
                    console, cmw.workspace_transcript(config, relocation["from"], relocation["sessionId"]),
                    cmw.workspace_transcript(config, workspace, relocation["sessionId"]))
        except cmw.RelocationConflict:
            outcome({"phase": "not_submitted", "reason": "claude_workspace_relocation_conflict"})
            return
        except WriterNotObserved:
            # The original is held with its reason and checked again at its
            # next delivery; nothing moved.
            outcome({"phase": "not_submitted", "reason": "console_stop_unconfirmed"})
            return
    prior = next((item for item in selected if item and cmw.canonical_uuid(item.get("sessionId"))
                  and cmw.workspace_transcript(config, workspace, item["sessionId"]).exists()), None)
    if selected[0] and (not prior or (acknowledgement and selected[0] is not prior)):
        outcome({"phase": "not_submitted", "reason": "claude_resume_session_missing",
                 "resumeUnavailable": {key: selected[0][key] for key in ("sessionId", "scope")}})
        return
    native = prior["sessionId"] if prior else start["freshNativeSessionId"]
    if prior and isinstance(prior.get("scope"), str) and not start.get("ownerAccountContinuation"):
        scope = prior["scope"]
    transcript = cmw.workspace_transcript(config, workspace, native)
    if not cmw.account_verified(profile, env):
        outcome({"phase": "not_submitted", "reason": "console_subscription_unverified"})
        return
    if acknowledgement:
        if text.lstrip().startswith("/") or any(ord(char) < 32 and char not in "\n\t" for char in text):
            send_outcome({"phase": "not_submitted", "reason": "console_acknowledgement_input_not_supported"})
        elif transcript.exists() != bool(prior):
            send_outcome({"phase": "not_submitted", "reason": "console_transcript_selection_changed"})
        elif not console.has_no_resident_writer():
            send_outcome({"phase": "not_submitted", "reason": "console_acknowledgement_resident_writer_present"})
        else:
            packet = cmw.contextual_packet(start, text)
            # The child keeps the same lease if this collector exits first.
            send_outcome(cmw.acknowledge(profile, env, native, prior, scope, start, coordinates, packet,
                                    writer_fd=writer_fd))
        return
    controller = start.get("controller") is True
    authorized_goal = start.get("nativeGoalCommand") is True
    command = command_input(text, authorized_goal)
    if authorized_goal and not command:
        outcome({"phase": "not_submitted", "reason": "console_goal_command_invalid"})
        return
    command_turn = command is not None
    if command_turn and "continuitySeed" in start:
        # A slash command cannot carry the block; it waits for a work turn.
        outcome({"phase": "not_submitted", "reason": "console_continuity_seed_command_turn"})
        return
    argument = command.removeprefix("/goal").strip() if authorized_goal else ""
    if argument.lower() in {"pause", "resume"}:
        # These are Gateway controls. Sending them literally would replace
        # the real condition with the word "pause" or "resume" in Claude.
        outcome({"phase": "not_submitted", "reason": "claude_goal_control_unavailable"})
        return
    goal_condition = argument if argument and argument.lower() not in GOAL_CLEAR else None
    packet = command if command_turn else cmw.contextual_packet(
        {k: v for k, v in start.items() if k != "sessionInstructions"}, text)

    # A resident console started with another standing identity (an earlier
    # revision or rank) restarts on the same transcript once it is truly idle.
    # While it is busy the restart stays due; staleness is read back from the
    # running process, so the next idle turn restarts it.
    readback = getattr(console, "launched_system_options", None)
    identity_stale = (readback is not None and bool(profile.get("binary")) and console.server_alive()
                      and standing_identity_stale(readback(), start, profile["binary"]))
    if identity_stale and not restart_idle(console, profile, native):
        identity_stale = False
        try:
            (console.state / IDENTITY_RESTART_DUE).write_text(str(int(time.time())))
        except OSError:
            pass

    resumed = start.get("resume") if isinstance(start.get("resume"), dict) else {}
    quota_resume = resumed.get("quotaBoundary") is True and resumed.get("sessionId") == native and not command_turn

    try:
        if ((start.get("ownerAccountContinuation") is True and start.get("accountRestart", True)) or restart or identity_stale
                or console_workspace(console) not in (None, workspace) or console.running_session() != native or not console.owned_server()):
            trust_workspace(config, workspace)
            launch = launch_command(profile, native, transcript.exists(), console.state, start)
            code_mode = session_code_mode(profile, transcript, native)
            if code_mode and not code_mode_requested(profile):
                print("This native session started in Code Mode and keeps it; ordinary tools need a fresh "
                      "native session.", file=sys.stderr, flush=True)
            env = dict(env, CLAUDE_CODE_EXPERIMENTAL_CODE_MODE="1" if code_mode else "0")
            console.start(launch, workspace, env)
            try:
                console.ready(code_mode=code_mode)
            except ValueError:
                console.stop()
                raise
            console.session_file().write_text(native)
            (console.state / "workspace").write_text(workspace)
            (console.state / IDENTITY_RESTART_DUE).unlink(missing_ok=True)
            if code_mode_requested(profile) and native_code_mode(transcript, native) == "ordinary":
                print("Claude confirms ordinary tools in this existing native session.", file=sys.stderr, flush=True)
        else:
            refresh_console_config(console, profile)
        ensure_forwarder(console, profile)
        if quota_resume and native_continued_after_quota(transcript, native):
            # A living console continues natively at the reset; its forwarder
            # already delivers that reply. Never submit the same work twice.
            if native_received_input(transcript, start["inputId"]):
                outcome({"phase": "not_submitted", "reason": "console_native_continued_after_quota"})
                return
            # A new input that never reached the session is not that work. The
            # boundary is history once the session worked again: submit it as an
            # ordinary turn. Refusing it kept the stale boundary forever, since
            # only a later completed turn clears it (Game Mode, 2026-12-06/07).
            quota_resume = False
        if quota_resume:
            if quota_waiting(console) or live_working(console.screen()):
                outcome({"phase": "not_submitted", "reason": "console_native_active_after_quota"})
                return
            packet = quota_continuation_packet(packet, transcript)
    except OwnerDialog as error:
        # The pool could not place the session on its owner's slot; the
        # reason names the exit (topic_failure_alerts.rs).
        print(f"Console startup failed: {error}", file=sys.stderr, flush=True)
        record_startup_failure(console, error)
        outcome({"phase": "not_submitted", "reason": "console_account_owner_dialog"})
        return
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"Console startup failed: {error if isinstance(error, ValueError) else type(error).__name__}",
              file=sys.stderr, flush=True)
        record_startup_failure(console, error)
        outcome({"phase": "not_submitted", "reason": "console_unit_start_failed"})
        return
    except Exception as error:  # noqa: BLE001 - nothing reached the native console yet
        # Any adapter fault before prepare_submission is provably not submitted.
        # Settle only this topic exactly, keep a private reason, and never let an
        # unexplained exit turn the original into an uncertain one.
        record_startup_failure(console, error)
        try:
            console.stop()
        except Exception:  # noqa: BLE001 - the not-submitted outcome is still exact
            pass
        outcome({"phase": "not_submitted", "reason": "console_start_failed"})
        return
    screen = console.screen()
    if blocking_dialog(screen):
        record_blocking_dialog(console, screen)
        # Nothing was written: a dialog owns the composer. Never uncertain.
        outcome({"phase": "not_submitted",
                 "reason": "console_quota_menu" if quota_menu(screen)
                 else "console_permission_waiting" if permission_modal(screen) else "console_dialog_waiting"})
        return
    progress_offered = start.get("progressStream") is True
    # Offer exactly what the SDK worker would for this kind of turn.
    full_access = start.get("humanOriginal") is True or start.get("routedHostAccess") is True
    # A local command owns its terminal panel until it settles. Natural input
    # stays queued; a verified goal start uses the normal model-turn protocol.
    steering_offered = full_access and (not command_turn or goal_condition is not None)
    modes = steer_modes(profile)
    offer_modes = steering_offered and set(modes.values()) != {"off"}
    cmw.send(coordinates, "prepare_submission", nativeSessionId=native, sessionScope=scope,
             inputAcceptance=True, workAcceptance=True,
             **({"steerToolCancel": True, "steerModes": modes} if offer_modes else {}),
             **({"previousSessionScope": prior["scope"]} if prior and start.get("ownerAccountContinuation") else {}),
             **({"progressStream": True} if progress_offered and full_access else {}),
             **({"workspace": start["workspace"]} if "workspace" in start else {}),
             **({"steering": True} if steering_offered else {}),
             **({"liveCorrectionReplies": True} if steering_offered else {}),
             **({"liveGoalClear": True} if goal_condition and steering_offered else {}),
             # The native interrupt key only stops this console's own turn, so
             # every committed turn offers it, whatever its access: otherwise an
             # interruption could only end the collector while the turn runs on.
             targetedInterrupt=True)
    decision = cmw.frame(12)
    if not (all(decision.get(k) == v for k, v in coordinates.items())
            and decision.get("type") == "submission_decision" and decision.get("committed") is True):
        outcome({"phase": "not_submitted", "reason": "gateway_submission_not_recorded"})
        return
    if PENDING_WORKSPACE_LEASE is not None:
        # Committed but not yet written to the console: wait for the shared
        # workspace instead of refusing the original. A longer wait is shown
        # to the human and recorded with its holder for diagnosis.
        lease_console, lease_workspace = PENDING_WORKSPACE_LEASE
        if await_workspace(lease_console, lease_workspace, LEASE_NOTICE_SECONDS) is None:
            waits = turn_wait_log(console.state)
            began = time.monotonic()
            waits({"event": "lease_wait_start", "inputId": start.get("inputId"),
                   "holder": sibling_working(lease_console, lease_workspace)})
            noticed = console_notice(profile, f"lease-wait-{start.get('inputId')}", LEASE_NOTICE)
            await_workspace(lease_console, lease_workspace)
            waits({"event": "lease_wait_end", "inputId": start.get("inputId"), "noticed": noticed,
                   "waitedSeconds": round(time.monotonic() - began + LEASE_NOTICE_SECONDS, 1)})
    steering = steering_offered and decision.get("steering") is True
    # A human message steered into any running turn (an encargo, a return, a
    # goal round, the human's own work) is answered in the turn, as native
    # Claude Code answers what a person types while it works.
    live_replies = bool(steering and decision.get("liveCorrectionReplies") is True)
    live_goal_clear = bool(goal_condition and steering and decision.get("liveGoalClear") is True)
    interruptible = decision.get("targetedInterrupt") is True
    progress = progress_offered and decision.get("progressStream") is True
    observe = decision.get("observeAcceptance") is True

    decider = None
    if not (steering and offer_modes and decision.get("steerToolCancel") is True
            and decision.get("steerModes") == modes):
        modes = {"text": "off", "voice": "off"}
    if set(modes.values()) != {"off"}:
        log_decision = steer_decision_log(console.state)
        reported = []

        def record_decision(entry):
            log_decision(entry)
            # Keep the resident journal bounded; the local log keeps the rest.
            if len(reported) < 2 * STEER_LIMIT:
                reported.append(entry["toolUseId"])
                cmw.send(coordinates, "steer_tool_decision", **entry)
        decider = SteerDecider(console.native_pid, record_decision)
    listener = None
    sock = console.state / "controller.sock"
    if controller:
        if sock.exists() or sock.is_symlink():
            sock.unlink()
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        listener.bind(str(sock))
        listener.listen(1)
    inbox = []
    bridge = Bridge(listener, coordinates, native, inbox) if listener else None

    journal = Journal(transcript)
    turn_rows = journal.rows
    _, event_offset = events_since(console.state, 0)
    guard_offset = loop_guard_offset(console.state)
    guard_stopped_at = None
    turn_start = journal.offset
    record_turn_rows(console.state, transcript, turn_start)
    trim_interim_replies(console.state, transcript, turn_start)
    (console.state / "transcript-path").write_text(str(transcript))
    (console.state / "turn-active").write_text(start["inputId"])
    (console.state / STEERS_OWED).unlink(missing_ok=True)
    words_due, words_here = (False, False) if command_turn else human_opening(start, text)
    # They are posted on their own only where the turn's answer goes.
    words_posted = words_due and words_here and isinstance(profile.get("forward"), dict)
    words_seen = False
    opening_created = False
    if words_due:
        opening_created = owe_first_words(console.state, start["inputId"], transcript if words_posted else None, journal.offset)
    human_marker = console.state / "turn-human"
    # Gateway's marker for this turn; the seat proxy's pool breaker learns it per typed text.
    human_turn = start.get("humanOriginal") is True
    if start.get("humanOriginal") is True and not goal_condition:
        # The human-waiting guard never refuses every tool of a human-driven turn.
        human_marker.write_text(start["inputId"])
    else:
        human_marker.unlink(missing_ok=True)
    goal_marker = console.state / "turn-goal"
    if goal_condition and not live_replies:
        # Older collectors use the console forwarder while a native goal is open.
        goal_marker.write_text(start["inputId"])
    else:
        goal_marker.unlink(missing_ok=True)
    screen_before = console.screen()

    root_seen = False
    goal_verified = False
    goal_cleared = False
    # The goal's own terminal was seen, met or ended by the guard: a later
    # steer's reply closes the turn without meeting the goal again.
    goal_finished = False
    clear_attempt = None
    checkpoint_at = time.monotonic()
    checkpoint_text = ""
    checkpoints = 0
    pending_steers = {}
    last_text = ""
    final_answer_id = None
    final_goal_status_id = None
    continued_goal = {}
    final_prompt_snapshot_id = None
    final_summary_id = None
    transcript_finished_at = None
    throttled = None
    quota_noticed = False
    work_observed = False
    stop_seen_at = None
    stop_requested = False
    interrupted = False
    interrupted_at = 0.0
    deadline = time.monotonic() + TURN_DEADLINE_SECONDS
    boundary_at = None
    last_accepted_at = 0.0

    def goal_settling():
        """The goal's own terminal is confirmed and every steer is answered.
        What follows in the transcript (the report of a background task) is not
        this turn's: it is left to the forwarder and never reopens the goal."""
        return (goal_condition is not None and transcript_finished_at is not None
                and set(submitted_steers).issubset(published_steers.union(answered_steers)))

    written = True
    try:
        try:
            if "nativeGoalRearm" in start:
                expected = start["nativeGoalRearm"] or {}
                if not goal_condition or goal_guard.rearm_superseded(
                        console.state, transcript, {**expected, "condition": goal_condition}):
                    return outcome({"phase": "not_submitted", "reason": "claude_goal_rearm_held"})
                if not command_ready(console):
                    # Claude works or somebody is writing: type nothing and ask
                    # again later; the forwarder waits for an idle, empty console.
                    goal_guard.request_rearm(console.state, {
                        "condition": goal_condition,
                        "id": expected.get("goalId") or (goal_guard.goal_state(transcript) or {}).get("id"),
                        "offset": expected.get("offset", journal.offset)}, tried=True)
                    return outcome({"phase": "not_submitted", "reason": "claude_goal_rearm_held"})
            if command_turn:
                console.command(packet)
            else:
                declare_turn_origin(profile, native, packet, human_turn)
                submission = original_paste(console, packet, transcript, native, start["inputId"])
                if submission == "not_submitted":
                    if opening_created:
                        goal_guard.opening_path(console.state, start["inputId"]).unlink(missing_ok=True)
                    return outcome({"phase": submission, "sessionId": native, "reason": "console_draft_not_submitted"})
                written = submission == "submitted"
        except (OSError, subprocess.SubprocessError):
            if command_turn:
                return outcome({"phase": "uncertain", "sessionId": native,
                                "reason": "console_original_write_unconfirmed"})
            written = False
        pasted_at = written_at = time.monotonic()
        # An original whose write is not confirmed can still appear in the
        # transcript. Until it does, no correction is pasted: that would clear
        # its draft from the composer.
        steers_open = steering and written
        if steers_open:
            cmw.send(coordinates, "steer_ready")
        while True:
            clear = None
            if steering and not steers_open and root_seen:
                steers_open = True
                cmw.send(coordinates, "steer_ready")
            # Gateway frames: interrupt, steer, controller replies (via bridge).
            buffered = cmw.buffered_frame()
            ready = [] if inbox or buffered else select.select([sys.stdin] + ([listener] if listener else []), [], [], .5)[0]
            if inbox or buffered or sys.stdin in ready:
                message = inbox.pop(0) if inbox else cmw.frame(5)
                if any(message.get(k) != v for k, v in coordinates.items()):
                    raise ValueError("Unexpected Gateway coordinates")
                if message.get("type") == "interrupt" and interruptible:
                    console.key("Escape")
                    interrupted = True
                    interrupted_at = time.monotonic()
                elif message.get("type") == "goal_clear" and live_goal_clear:
                    operation = message.get("operationId")
                    if (cmw.canonical_uuid(operation) and operation != clear_attempt
                            and set(message) == {*coordinates, "type", "operationId",
                                                  "nativeSessionId", "condition"}):
                        clear = message
                elif (message.get("type") == "steer" and steering and not (stop_requested or interrupted)
                      and len(pending_steers) < STEER_LIMIT
                      and time.monotonic() < deadline - DEADLINE_STEER_CUTOFF_SECONDS):
                    sid = message.get("id")
                    if (cmw.canonical_uuid(sid) and sid not in submitted_steers
                            and isinstance(message.get("text"), str)):
                        kind = message.get("kind") if message.get("kind") in ("text", "voice") else "text"
                        mode = modes[kind] if message.get("priority") == "human" and decider else "off"
                        verdict, reason = ("normal", "off") if mode == "off" else steer_intent.classify(
                            message["text"], kind, reactive=mode == "reactive")
                        if mode != "off":
                            log_decision({"steerId": sid, "kind": kind, "outcome": verdict, "reason": reason})
                        if verdict == "stop" and interruptible:
                            # The explicit interruption, decided by Gateway;
                            # keep intervening messages in Gateway until it arrives.
                            stop_requested = True
                            cmw.send(coordinates, "steer_stop", id=sid, reason=reason)
                            continue
                        author_kind, steer_packet = prepare_steer(
                            console.state, start["inputId"], message, live_replies, goal_condition is not None)
                        if author_kind != "human":
                            session_steers.add(sid)
                        if author_kind == "session_context":
                            no_reply_steers.add(sid)
                        console.paste_reached_enter = False
                        try:
                            declare_turn_origin(profile, native, steer_packet, human_turn)
                            pasted = console.paste(steer_packet) is not False
                        except (OSError, subprocess.SubprocessError):
                            pasted = False
                        if pasted or console.paste_reached_enter:
                            written_at = time.monotonic()
                            pending_steers[steer_packet] = sid
                            submitted_steers.append(sid)
                        if not pasted:
                            # This says nothing about the turn, which goes on.
                            # After Enter the correction can still appear in the
                            # transcript. Before it, the correction was not
                            # submitted: Gateway delivers it after this turn.
                            # Neither is pasted again here nor owes an answer now.
                            if console.paste_reached_enter:
                                unconfirmed_steers.add(sid)
                            else:
                                session_steers.discard(sid)
                                no_reply_steers.discard(sid)
                            release_steer_replies(console.state, {sid})
                            turn_wait_log(console.state)({"event": "steer_write_unconfirmed", "steerId": sid,
                                                          "submitted": console.paste_reached_enter})
                        elif decider and (verdict == "urgent" or (mode in ("on", "reactive") and verdict == "normal")):
                            decider.steer(sid)
            if listener is not None and listener in ready:
                bridge.serve()
            for row in () if goal_settling() else journal.poll():
                if decider is not None:
                    decider.observe(row, native)
                superseded = replies.observe(row, native)
                if superseded:
                    matched, rest = False, None
                    if live_replies:
                        matched, rest = consume_marked_replies(
                            coordinates, superseded, accepted_steers, session_steers,
                            no_reply_steers, published_steers, publish_single_human=True)
                    suppressed = published_steers | session_steers
                    if matched and not rest:
                        record_interim_reply(console.state, superseded, suppressed, publish=False)
                    else:
                        record_interim_reply(console.state, superseded, suppressed, rest or None)
                if (row.get("type") == "system" and row.get("subtype") == "stop_hook_summary"
                        and row.get("sessionId") == native and not row.get("isSidechain")):
                    boundary_at = time.monotonic()
                if goal_verified and native_goal_cleared(row, native, goal_condition):
                    goal_cleared = True
                    if submitted_control is not None:
                        cmw.send(coordinates, "goal_control_result", operationId=submitted_control[0],
                                 phase="applied", nativeReceiptId=row["uuid"])
                        submitted_control = None
                if goal_condition and native_goal_set(row, native, goal_condition):
                    goal_verified = True
                    goal_cleared = goal_finished = False
                    if not root_seen and observe:
                        cmw.send(coordinates, "input_accepted", nativeSessionId=native)
                    root_seen = True
                    if not last_text:
                        last_text = f"Goal set: {goal_condition}"
                prompt = prompt_of(row)
                if prompt is not None:
                    command_name = packet.split()[0] if command_turn else None
                    arrived = [sid for sid, _ in goal_guard.gateway_packets(prompt)]
                    steers = [sid for sid in pending_steers.values() if sid in arrived and sid not in accepted_steers]
                    root = start["inputId"] in arrived or not arrived and (
                        prompt == packet or command_turn and (
                            prompt.strip().startswith(packet)
                            or f"<command-name>{command_name}</command-name>" in prompt))
                    if root:
                        if not root_seen and observe and not goal_condition:
                            cmw.send(coordinates, "input_accepted", nativeSessionId=native)
                        if not goal_condition:
                            root_seen = True
                    for sid in steers:
                        accepted_steers.add(sid)
                        last_accepted_at = time.monotonic()
                        if sid in unconfirmed_steers:
                            unconfirmed_steers.discard(sid)
                            if sid not in session_steers:
                                owe_steer_reply(console.state, start["inputId"], sid, live_replies)
                        if decider is not None:
                            decider.accepted(sid)
                        last_text = ""
                        answered_steers = []
                        cmw.send(coordinates, "steer_accepted", ids=[sid])
                    if (not root and not steers and root_seen and prompt.startswith("Stop hook feedback")
                            and last_text and progress):
                        cmw.send(coordinates, "native_progress",
                                 progress={"kind": "checkpoint", "iteration": 1, "text": last_text[:3000]})
                    stop_seen_at = None
                    final_answer_id = final_goal_status_id = final_prompt_snapshot_id = None
                    final_summary_id = transcript_finished_at = None
                if live_replies and (goal_verified or not goal_condition):
                    response = correction_reply.observe(row, native, goal_condition, pending_steers)
                    if response:
                        sid, reply, text = response
                        if (sid in accepted_steers and sid not in published_steers
                                and sid not in no_reply_steers):
                            cmw.send(coordinates, "steer_reply", id=sid, replyId=reply, text=text)
                            published_steers.add(sid)
                if root_seen and row.get("type") == "assistant" and not row.get("isSidechain"):
                    limit = subscription_limit(row, native)
                    if limit is not None:
                        throttled = (limit, time.monotonic())
                        if not quota_noticed:
                            quota_noticed = True
                            noticed = console_notice(profile, f"quota-{start.get('inputId')}", quota_notice(limit))
                            turn_wait_log(console.state)({"event": "quota_limited", "inputId": start.get("inputId"),
                                                          "resetsAt": limit.get("resets_at"), "noticed": noticed})
                        continue
                    body = text_of(row).strip()
                    if row.get("sessionId") == native and not row.get("error"):
                        throttled = None
                        work_observed |= bool(row.get("requestId") or (row.get("message") or {}).get("content"))
                    if body:
                        # Marked reply block(s) answer their own steers; any
                        # trailing text is this turn's text for the human.
                        text, update_last_text = marked_turn_text(
                            coordinates, row, body, live_replies, accepted_steers,
                            session_steers, no_reply_steers, published_steers)
                        if update_last_text:
                            last_text = text
                        if words_due and not words_seen and not row.get("error"):
                            words_seen = True
                            if words_posted and (row.get("message") or {}).get("stop_reason") != "end_turn":
                                checkpoint_text = last_text  # The forwarder posts it: no checkpoint repeats it.
                        answered_steers = []
                        if (row.get("requestId") and
                                (row.get("message") or {}).get("stop_reason") == "end_turn"):
                            answered_steers = [sid for sid in submitted_steers
                                               if sid in accepted_steers and sid not in published_steers]
                        # Interim assistant text is not streamed as a draft: the final
                        # answer replaces it, so readers saw text vanish mid-read. A
                        # complete reply this text supersedes was handed to the
                        # forwarder above (CompleteReplies) and is published whole.
                    stop_seen_at = None
                    final_answer_id = None
                    message = row.get("message") or {}
                    if body and row.get("sessionId") == native and message.get("stop_reason") == "end_turn":
                        final_answer_id = row.get("uuid")
                    continued_goal = {}
                    final_goal_status_id = final_prompt_snapshot_id = None
                    final_summary_id = transcript_finished_at = None
                if final_answer_id and guard_stop_summary(row, native):
                    # The guard ended a native goal continuation after this answer:
                    # the summary closes the turn, whatever rows Claude writes around it.
                    final_summary_id = row["uuid"]
                    transcript_finished_at = time.monotonic()
                    goal_finished = goal_condition is not None
                elif final_answer_id and row.get("sessionId") == native and not row.get("isSidechain"):
                    parent = row.get("parentUuid")
                    # An ordinary reply while an earlier session goal is active: the
                    # goal's Stop hook continues the work after the reply. The reply
                    # is this turn's answer; the goal keeps running natively.
                    continued = goal_continues_after_reply(continued_goal, row, final_answer_id)
                    if continued is True:
                        if (root_seen and last_text and not goal_condition and not interrupted
                                and set(submitted_steers).issubset(
                                    published_steers.union(answered_steers, unconfirmed_steers))):
                            return outcome({"phase": "completed", "sessionId": native,
                                            **full_reply(last_text, start)})
                    if parent == final_answer_id and completed_goal_status(row, goal_condition):
                        final_goal_status_id = row.get("uuid")
                    elif (parent in {final_answer_id, final_goal_status_id} - {None}
                          and row.get("type") == "attachment"
                          and (row.get("attachment") or {}).get("type") == "prompt_snapshot"
                          and cmw.canonical_uuid(row.get("uuid"))):
                        # Claude can record its prompt snapshot between the
                        # answer and the Stop summary, also outside a goal.
                        final_prompt_snapshot_id = row["uuid"]
                    elif row.get("type") == "system":
                        if (row.get("subtype") == "stop_hook_summary" and parent
                                and parent in {final_answer_id, final_goal_status_id, final_prompt_snapshot_id}
                                and (not goal_condition or final_goal_status_id or goal_cleared or goal_finished)
                                and row.get("preventedContinuation") is False):
                            final_summary_id = row.get("uuid")
                        elif (final_summary_id and row.get("subtype") == "turn_duration"
                              and parent == final_summary_id):
                            transcript_finished_at = time.monotonic()
                            goal_finished = goal_condition is not None
                if root_seen and command_turn:
                    raw_body = row.get("content", "") if row.get("type") == "system" else (prompt or "")
                    found = re.search(r"<local-command-stdout>(.*?)</local-command-stdout>", raw_body, re.S)
                    if found and found.group(1).strip():
                        last_text = found.group(1).strip()
                if goal_settling():
                    break
            if published_steers - released_steers:
                # A published answer no longer holds the turn's tools.
                release_steer_replies(console.state, published_steers)
                released_steers = set(published_steers)
            if words_due:
                opening = goal_guard.opening_record(console.state, start["inputId"]) if words_posted else None
                if goal_guard.opening_released(opening) if opening else not words_posted and words_seen:
                    # Handed over (or said, where nothing is posted): the tools are free.
                    words_due = False
                    release_steer_replies(console.state, (), opening=True)
            if decider is not None and not (stop_requested or interrupted):
                decider.tick()
            if goal_condition and not goal_verified and time.monotonic() - pasted_at > 8 and idle_now(console):
                print("Claude did not confirm the requested native goal; input will not be repeated.",
                      file=sys.stderr, flush=True)
                return outcome({"phase": "uncertain", "sessionId": native,
                                "reason": "console_native_goal_unverified"})
            if command_turn and not goal_condition and not root_seen and time.monotonic() - pasted_at > 4 and idle_now(console):
                before_lines = set(screen_before.splitlines())
                panel = [line.rstrip() for line in console.screen().splitlines()
                         if line.strip() and line not in before_lines
                         and not set(line.strip()) <= set("▔─╌━ ")]
                body = "\n".join(panel[-40:])
                console.key("Escape")
                return outcome({"phase": "completed", "sessionId": native,
                                **full_reply(body or "(no output)", start)})
            if (not command_turn and not root_seen and
                    time.monotonic() - pasted_at > NATIVE_ACCEPTANCE_TIMEOUT and idle_now(console)):
                return outcome({"phase": "uncertain", "sessionId": native,
                                "reason": "console_native_acceptance_unconfirmed"})
            due = time.monotonic() - checkpoint_at >= PROGRESS_INTERVAL_SECONDS
            if progress and root_seen and due and last_text and last_text != checkpoint_text:
                checkpoints += 1
                cmw.send(coordinates, "native_progress",
                         progress={"kind": "checkpoint", "iteration": checkpoints,
                                   "text": last_text[:3000]})
                checkpoint_at, checkpoint_text = time.monotonic(), last_text
            events, event_offset = events_since(console.state, event_offset)
            if os.environ.get("CONSOLE_DEBUG"):
                print(json.dumps({"root": root_seen, "stop": stop_seen_at, "text": bool(last_text),
                                  "offset": journal.offset, "events": len(events)}), file=sys.stderr, flush=True)
            for event in events:
                if event.get("hook_event_name") == "Stop":
                    stop_seen_at = time.monotonic()
                elif event.get("hook_event_name") == "UserPromptSubmit" and root_seen:
                    stop_seen_at = None
            # Stop hook events are asynchronous and may belong to the previous
            # physical reply. Only its linked transcript terminal can close work.
            now = time.monotonic()
            if throttled is not None and not interrupted:
                limit, seen_at = throttled
                # The usage menu's own footer reads as working; it is the refusal's settled screen.
                if now - seen_at >= 2 and (idle_now(console) or quota_waiting(console)
                                           or quota_menu(console.screen())):
                    return outcome({"phase": "subscription_limited", "sessionId": native,
                                    "limit": limit, "workObserved": work_observed,
                                    "terminalObserved": True,
                                    # Only a refusal before any native work can resume the same input.
                                    # Claude's own armed countdown is a settled refusal too: Gateway's
                                    # continuation still refuses while it is armed or after it ran
                                    # (console_native_active/continued_after_quota), and a failover
                                    # releases it before moving the session to another account.
                                    "quotaResumeBound": (transcript.is_file() and not work_observed
                                                         and not submitted_steers
                                                         and (idle_now(console) or quota_waiting(console))),
                                    "steerSubmitted": submitted_steers})
            if submitted_control is not None and now >= submitted_control[1]:
                cmw.send(coordinates, "goal_control_result", operationId=submitted_control[0],
                         phase="uncertain")
                submitted_control = None
            if clear is not None:
                operation = clear["operationId"]
                if (clear_attempt is not None or not goal_verified or goal_cleared or final_goal_status_id
                        or clear["nativeSessionId"] != native or clear["condition"] != goal_condition
                        or interrupted or console.running_session() != native or not console.owned_server()):
                    cmw.send(coordinates, "goal_control_result", operationId=operation, phase="known_unsent")
                else:
                    clear_attempt = operation
                    submitted_control = (operation, now + 8)
                    try:
                        console.command("/goal clear")
                    except (OSError, subprocess.SubprocessError):
                        cmw.send(coordinates, "goal_control_result", operationId=operation, phase="uncertain")
                        submitted_control = None
            local_command_finished = (command_turn and not goal_condition
                                      and not submitted_steers and idle_now(console))
            if (root_seen and last_text and (not goal_condition or goal_verified)
                    and (local_command_finished or settled_console_reply(
                        transcript_finished_at, now, submitted_steers, published_steers.union(answered_steers)))):
                if interrupted:
                    return outcome({"phase": "interrupted", "sessionId": native, "cancelled": []})
                return outcome({"phase": "completed", "sessionId": native,
                                **full_reply(last_text, start)})
            unanswered = set(submitted_steers) - published_steers.union(answered_steers)
            # A received Stop decides the exit: its branch below.
            # Each write has its own window, from Claude's answer or the write.
            if (transcript_finished_at is not None and unanswered and not interrupted
                    and now - max(transcript_finished_at, written_at) >= CORRECTION_ARRIVAL_SECONDS
                    and idle_now(console)):
                if (root_seen and last_text and not unanswered & accepted_steers
                        and (not goal_condition or goal_verified)):
                    # The turn is complete without them: Gateway reads from the
                    # missing receipt that each of these is uncertain by itself.
                    return outcome({"phase": "completed", "sessionId": native,
                                    **full_reply(last_text, start)})
                return outcome({"phase": "uncertain", "sessionId": native,
                                "reason": "console_correction_terminal_unconfirmed"})
            if interrupted and time.monotonic() - interrupted_at > 3 and (stop_seen_at or not console.working()):
                return outcome({"phase": "interrupted", "sessionId": native, "cancelled": []})
            stopped, guard_offset = loop_guard_stopped(console.state, guard_offset, native)
            if stopped and guard_stopped_at is None:
                guard_stopped_at = now
            if (guard_stopped_at is not None and root_seen and not interrupted and throttled is None
                    and now - guard_stopped_at >= LOOP_GUARD_SETTLE_SECONDS
                    and (idle_now(console) or now - guard_stopped_at >= LOOP_GUARD_BOUND_SECONDS)):
                # The loop guard ended this turn (PostToolUse continue:false):
                # Claude leaves no Stop hook and no assistant terminal. The
                # guard's record is the terminal; the session stays resumable
                # (Gateway stamps the boundary) and the stop was spooled for
                # the Integradora's alert. The topic is told now, not later.
                console_notice(profile, f"loop-guard-{start.get('inputId')}",
                               "El turno se detuvo por el guardián de bucles (el mismo error se repetía). "
                               "La sesión conserva su trabajo; cualquier mensaje la continúa.")
                turn_wait_log(console.state)({"event": "loop_guard_stopped", "inputId": start.get("inputId")})
                return outcome({"phase": "interrupted", "sessionId": native, "cancelled": [],
                                "reason": "console_loop_guard_stopped"})
            if not console.server_alive():
                return outcome({"phase": "uncertain", "sessionId": native, "reason": "console_exited"})
            if now >= deadline:
                # Close at a confirmed boundary: every pasted correction has a
                # native receipt and Claude stopped (or reached a Stop receipt)
                # after the last one. Later corrections were never pasted.
                confirmed = set(submitted_steers).issubset(accepted_steers)
                settled = (boundary_at is not None and boundary_at >= last_accepted_at) or idle_now(console)
                if (confirmed and settled) or now >= deadline + DEADLINE_GRACE_SECONDS:
                    return outcome({"phase": "uncertain", "sessionId": native, "reason": "console_turn_deadline"})
    finally:
        try:
            # Only rows this turn read are its own; the forwarder takes the rest.
            record_turn_rows(console.state, transcript, turn_start, journal.offset)
            # For a forwarder that started before `turn-rows` existed.
            (console.state / "forward-from").write_text(str(journal.offset))
            (console.state / "turn-active").unlink()
        except FileNotFoundError:
            pass
        try:
            (console.state / "turn-goal").unlink()
        except FileNotFoundError:
            pass
        (console.state / "turn-human").unlink(missing_ok=True)
        # Owed answers belong to this turn only; its opening record is the
        # forwarder's, so this worker's end loses neither words nor notice.
        (console.state / STEERS_OWED).unlink(missing_ok=True)
        if listener:
            listener.close()
            try:
                sock.unlink()
            except FileNotFoundError:
                pass



if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["--console-inventory"]:
            print(json.dumps(console_inventory()))
            sys.exit(0)
        if len(sys.argv) != 3 or sys.argv[1] not in {"--profile", "--check-profile", "--terminal-receipt", "--input-receipt", "--correction-receipt", "--console-status", "--console-lifecycle", "--unanswered-receipt", "--workspace-settle"}:
            raise ValueError("Select an owner console profile")
        if sys.argv[1] in {"--terminal-receipt", "--input-receipt", "--correction-receipt"}:
            profile, _ = load_profile(sys.argv[2])
            request = cmw.frame(5)
            known = {"inputId", "sessionId", "workspace"}
            if set(request) != known or not all(cmw.canonical_uuid(request.get(key)) for key in ("inputId", "sessionId")) \
                    or request.get("workspace") != profile["workspace"]:
                raise ValueError("Terminal receipt does not match the selected console")
            cfg = selected_config(profile, request["sessionId"])
            path = cmw.workspace_transcript(cfg, profile["workspace"], request["sessionId"])
            if sys.argv[1] == "--input-receipt":
                print(json.dumps(retained_input_receipt(path, request["sessionId"], request["inputId"])))
            else:
                published = {source for source, publish in interim_replies(STATE_ROOT / str(profile["topicId"])).items()
                             if publish}
                print(json.dumps(retained_terminal_receipt(path, request["sessionId"], request["inputId"],
                                                           correction=sys.argv[1] == "--correction-receipt",
                                                           published=published)))
        elif sys.argv[1] == "--unanswered-receipt":
            profile, _ = load_profile(sys.argv[2])
            request = cmw.frame(5)
            if set(request) != {"inputId", "sessionId", "workspace"} or not all(
                    cmw.canonical_uuid(request.get(key)) for key in ("inputId", "sessionId")
            ) or request.get("workspace") != profile["workspace"]:
                raise ValueError("Unanswered receipt does not match the selected console")
            console = Console(profile["topicId"])
            if not console.has_no_resident_writer():
                raise ValueError("Selected console still has a writer")
            config = selected_config(profile, request["sessionId"])
            path = cmw.workspace_transcript(config, profile["workspace"], request["sessionId"])
            receipt = retained_unanswered_receipt(path, request["sessionId"], request["inputId"])
            if not console.has_no_resident_writer():
                raise ValueError("Selected console acquired a writer during observation")
            print(json.dumps(receipt))
        elif sys.argv[1] == "--console-lifecycle":
            profile, _ = load_profile(sys.argv[2])
            print(json.dumps(lifecycle_console(profile, cmw.frame(5))))
        elif sys.argv[1] == "--console-status":
            profile, _ = load_profile(sys.argv[2])
            request = cmw.frame(5)
            native = request.get("sessionId")
            if set(request) != {"sessionId"} or not cmw.canonical_uuid(native):
                raise ValueError("Select the exact native session")
            config = selected_config(profile, native)
            path = cmw.workspace_transcript(config, profile["workspace"], native)
            console = Console(profile["topicId"])
            owned = console.owned_server() and console.running_session() == native
            print(json.dumps({"sessionId": native, "resident": owned,
                              "codeMode": native_code_mode(path, native),
                              "codeModeRequested": code_mode_requested(profile)}))
        elif sys.argv[1] == "--workspace-settle":
            print(json.dumps(settle_workspace(sys.argv[2], cmw.frame(5))))
        elif sys.argv[1] == "--check-profile":
            profile, _ = load_profile(sys.argv[2])
            cfg = profile.get("configurationDirectory")
            env = dict(cmw.launcher.environment(False, cfg), HOME=profile["home"],
                       **seat_proxy_environment(profile))
            if not cmw.account_verified(profile, env):
                raise ValueError("Console subscription unverified")
        else:
            main(sys.argv[2])
    except (OSError, ValueError, KeyError, TimeoutError, subprocess.SubprocessError) as error:
        if len(sys.argv) > 1 and sys.argv[1] == "--check-profile":
            # A failed profile check names its cause; a release preflight that
            # only sees "exit 1" cannot tell a bad profile from a passing blip.
            print(f"check-profile: {type(error).__name__}: {str(error)[:200]}", file=sys.stderr)
        sys.exit(1)
