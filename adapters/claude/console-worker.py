#!/usr/bin/env python3
"""Gateway turns on a persistent interactive Claude Code console per topic.

The console runs in a tmux server owned by its own systemd user unit, so it
survives the end of a Gateway turn and Gateway restarts: background agents,
goals and queued corrections keep running natively. Each Gateway turn pastes
its input into the console, follows the native transcript for acceptance,
progress and the final answer, and reports the usual worker outcome.
"""
import fcntl
import hashlib
import importlib.util
import json
import os
import re
import select
import shlex
import signal
import socket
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

SCHEMA = cmw.SCHEMA
STATE_ROOT = Path.home() / ".local/state/dm-claude-console"
WORKING_MARKERS = ("esc to interrupt", "esc to cancel")
STEER_LIMIT = 8
QUOTA_WINDOWS = ("five_hour", "seven_day", "seven_day_opus", "seven_day_sonnet")
QUOTA_TEXT = re.compile(
    r"^You've hit your (5-hour|weekly) limit · resets (1[0-2]|[1-9])(?::([0-5][0-9]))?(am|pm) \(UTC\)$")
# The same historical context the SDK worker gives a quota continuation.
QUOTA_BOUNDARY_CONTEXT = ("Gateway resume context. An earlier input ended at a quota boundary. It remains "
                          "historical context. Follow the current input and do not repeat prior operations "
                          "based solely on that earlier input.")
AGENT_FILE = re.compile(r"agent-([0-9a-z]{6,64})\.jsonl")
MAX_RESUMED_AGENTS = 8


def load_profile(path):
    raw = cmw.private_bytes(path)
    profile = json.loads(raw)
    required = {"binary", "home", "workspace", "topicId", "model", "subscriptionEmail", "body"}
    optional = {"configurationDirectory", "sharedDmk", "effort", "codeMode", "forward",
                "sharedSkillsDirectory", "matrixFoundation", "matrixMessaging", "matrixStatusCommand",
                "aggressiveSteer", "aggressiveSteerVoice"}
    if required - profile.keys() or profile.keys() - required - optional:
        raise ValueError("Invalid console profile")
    profile["topicId"] = cmw.topic_key(profile["topicId"])
    for key in ("binary", "home", "workspace"):
        if not os.path.isabs(profile[key]):
            raise ValueError("Console profile paths must be absolute")
    return profile, hashlib.sha256(b"claude-console/v1\n" + raw).hexdigest()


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
        return subprocess.run(["/usr/bin/tmux", "-L", self.name, *args], check=check,
                              capture_output=capture, text=True, timeout=10)

    def server_alive(self):
        return self.tmux("has-session", "-t", "main", check=False, capture=True).returncode == 0

    def screen(self):
        out = self.tmux("capture-pane", "-p", "-t", "main", check=False, capture=True)
        return out.stdout if out.returncode == 0 else ""

    def working(self):
        text = self.screen().lower()
        return any(marker in text for marker in WORKING_MARKERS)

    def session_file(self):
        return self.state / "native-session"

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
                and not self.server_alive() and not (self.state / "turn-active").exists())

    def stop(self):
        subprocess.run(["systemctl", "--user", "stop", self.name], env=systemd_env(),
                       capture_output=True, timeout=20)

    def start(self, command, workspace, env):
        self.stop()
        subprocess.run(["systemctl", "--user", "reset-failed", self.name], env=systemd_env(),
                       capture_output=True, timeout=10)
        subprocess.run(["systemd-run", "--user", f"--unit={self.name}", "--collect",
                        "-p", "KillMode=control-group", "/usr/bin/tmux", "-D", "-L", self.name],
                       env=systemd_env(), check=True, capture_output=True, timeout=20)
        deadline = time.monotonic() + 10
        while self.tmux("ls", check=False, capture=True).returncode not in (0, 1) or not self.socket.exists():
            if time.monotonic() > deadline:
                raise ValueError("Console server did not start")
            time.sleep(.2)
        inner = " ".join(shlex.quote(part) for part in
                         ["/usr/bin/env", "-i", *(f"{k}={v}" for k, v in env.items()), *command])
        # Keep the pane after an unexpected exit so the reason is visible.
        launch = "/bin/sh -c " + shlex.quote(inner + "; echo CLAUDE_EXITED=$?; sleep 300")
        self.tmux("new-session", "-d", "-s", "main", "-x", "160", "-y", "45", "-c", workspace, launch)

    def paste(self, text):
        buffer = self.state / "paste"
        buffer.write_text(text)
        buffer.chmod(0o600)
        self.tmux("load-buffer", "-b", "gw", str(buffer))
        self.tmux("paste-buffer", "-p", "-d", "-b", "gw", "-t", "main")
        time.sleep(.3)
        self.tmux("send-keys", "-t", "main", "Enter")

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
    path = state / "steer-decisions.jsonl"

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
        if not self.path.exists():
            return []
        with open(self.path, "rb") as stream:
            stream.seek(self.offset)
            raw = stream.read(16 * 1024 * 1024)
        end = raw.rfind(b"\n") + 1
        self.offset += end
        fresh = []
        for line in raw[:end].splitlines():
            try:
                fresh.append(json.loads(line))
            except ValueError:
                continue
        self.rows.extend(fresh)
        return fresh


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
    period, hour, minute, meridiem = match.groups()
    window = "seven_day" if period == "weekly" else "five_hour"
    if limit.get("window", window) != window:
        return limit
    now = time.time() if now is None else now
    day = int(now // 86400) * 86400
    reset = day + ((int(hour) % 12 + (12 if meridiem == "pm" else 0)) * 60 + int(minute or 0)) * 60
    if reset <= now:
        # A past clock time alone cannot establish the date of a weekly reset.
        if window == "seven_day":
            return {"window": window}
        reset += 86400
    return {"window": window, "resets_at": reset}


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
    refused = False
    for row in _tail_rows(transcript):
        if row.get("sessionId") not in (None, native) or row.get("isSidechain"):
            continue
        if native_quota_limit(row) is not None:
            refused = True
        elif refused and row.get("type") == "assistant" and not row.get("error"):
            return True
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


def retained_terminal_receipt(path, native, input_id):
    """Read a finished original from the pinned console's native transcript."""
    marker = f"[Gateway original {input_id}]"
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
    root = answer = summary = terminal = None
    for line in data.splitlines():
        row = json.loads(line)
        if row.get("sessionId") != native or row.get("isSidechain"):
            continue
        prompt = prompt_of(row)
        if prompt is not None and marker in prompt:
            if root is not None or row.get("type") != "user":
                raise ValueError("Ambiguous original in native transcript")
            root = row
        elif root is not None and terminal is None:
            if prompt is not None and row.get("type") == "user":
                raise ValueError("A different prompt precedes the terminal receipt")
            if row.get("type") == "assistant":
                message = row.get("message") or {}
                answer = row if message.get("stop_reason") == "end_turn" and text_of(row).strip() else None
                summary = None
            if answer and row.get("type") == "system":
                if (row.get("subtype") == "stop_hook_summary" and row.get("parentUuid") == answer.get("uuid")
                        and row.get("preventedContinuation") is False):
                    summary = row
                elif (summary and row.get("subtype") == "turn_duration"
                      and row.get("parentUuid") == summary.get("uuid")):
                    terminal = row
    if not all(row and cmw.canonical_uuid(row.get("uuid")) for row in (root, answer, summary, terminal)):
        raise ValueError("No exact terminal receipt for the original")
    text = text_of(answer).strip()
    if len(text.encode()) > 65000:
        raise ValueError("Native answer exceeds the retained result bound")
    return {"inputId": input_id, "sessionId": native, "rootId": root["uuid"],
            "answerId": answer["uuid"], "terminalId": terminal["uuid"], "text": text}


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


def hooks_settings(state):
    hook = [sys.executable, "-B", str(Path(__file__).with_name("console-hook.py")), str(state / "events.jsonl")]
    command = " ".join(shlex.quote(part) for part in hook)
    entry = [{"hooks": [{"type": "command", "command": command}]}]
    return {"hooks": {"Stop": entry, "UserPromptSubmit": entry},
            "skipDangerousModePermissionPrompt": True}


def launch_command(profile, native, resume, state, start, controller):
    settings = state / "settings.json"
    settings.write_text(json.dumps(hooks_settings(state)))
    settings.chmod(0o600)
    prompt_parts = [part for part in (start.get("standingIdentity"), start.get("sessionInstructions"))
                    if isinstance(part, str) and part.strip()]
    options = ["--append-system-prompt", "\n\n".join(prompt_parts)] if prompt_parts else []
    skills = profile.get("sharedSkillsDirectory")
    if skills:
        plugin = state / "shared-skills"
        (plugin / ".claude-plugin").mkdir(parents=True, exist_ok=True)
        (plugin / ".claude-plugin" / "plugin.json").write_text(json.dumps({"name": "compaii-shared", "version": "1.0.0"}))
        link = plugin / "skills"
        if not link.is_symlink():
            link.symlink_to(skills)
        options.extend(("--plugin-dir", str(plugin)))
    mcp_args, _ = mcp_config(profile, state, controller)
    command = [profile["binary"], "--resume" if resume else "--session-id", native,
               "--model", profile["model"], "--settings", str(settings),
               "--permission-mode", "bypassPermissions", *mcp_args, *options]
    if profile.get("effort"):
        command.extend(("--effort", profile["effort"]))
    return command


def mcp_config(profile, state, controller):
    servers = {}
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
                             "args": ["-B", str(Path(__file__).with_name("console-status-mcp.py")), str(status_config)]}
    if controller:
        servers["gateway"] = {"type": "stdio", "command": sys.executable,
                              "args": ["-B", str(Path(__file__).with_name("code-mode-mcp.py")),
                                       str(state / "controller.sock")]}
    if not servers:
        return [], []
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


def ensure_forwarder(console, profile):
    """Keep one forwarder window running this release's forwarder."""
    forward = profile.get("forward")
    if not isinstance(forward, dict):
        return
    script = str(Path(__file__).with_name("console-forwarder.py"))
    windows = console.tmux("list-windows", "-t", "main", "-F", "#{window_name} #{pane_start_command}",
                           check=False, capture=True).stdout
    current = [line for line in windows.splitlines() if line.startswith("forwarder ")]
    if current and script in current[0]:
        return
    if current:
        console.tmux("kill-window", "-t", "main:forwarder", check=False)
    console.tmux("new-window", "-d", "-t", "main", "-n", "forwarder",
                 " ".join(shlex.quote(str(part)) for part in [
                     sys.executable, "-B", script, console.state, forward["chat"], forward["thread"],
                     forward["gateway"], forward["config"]]))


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
        if other.server_alive() and other.working():
            return state.name
    return None


def idle_now(console):
    return not console.working()


def main(path):
    profile, scope = load_profile(path)
    config = profile.get("configurationDirectory", str(Path(profile["home"]) / ".claude"))
    env = dict(cmw.launcher.environment(profile.get("codeMode", False) is True,
                                        config if "configurationDirectory" in profile else None),
               HOME=profile["home"])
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
        # A read-only acknowledgement needs no workspace lease.
        if not acknowledgement and (workspace_lease(profile["workspace"]) is None
                                    or sibling_working(console, profile["workspace"])):
            outcome({"phase": "not_submitted", "reason": "console_workspace_busy"})
            return
        run_turn(profile, scope, config, env, start, coordinates, outcome, console, acknowledgement, lease.fileno())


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


def run_turn(profile, scope, config, env, start, coordinates, outcome, console, acknowledgement, writer_fd):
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
            if console.working():
                outcome({"phase": "not_submitted", "reason": "console_writer_busy"})
                return
            console.stop()
            restart = True
        try:
            cmw.relocate_transcript(config, relocation["from"], workspace, relocation["sessionId"])
        except cmw.RelocationConflict:
            outcome({"phase": "not_submitted", "reason": "claude_workspace_relocation_conflict"})
            return
    prior = next((item for item in selected if item and cmw.canonical_uuid(item.get("sessionId"))
                  and cmw.workspace_transcript(config, workspace, item["sessionId"]).exists()), None)
    if selected[0] and (not prior or (acknowledgement and selected[0] is not prior)):
        outcome({"phase": "not_submitted", "reason": "claude_resume_session_missing",
                 "resumeUnavailable": {key: selected[0][key] for key in ("sessionId", "scope")}})
        return
    native = prior["sessionId"] if prior else start["freshNativeSessionId"]
    if prior and isinstance(prior.get("scope"), str):
        scope = prior["scope"]
    transcript = cmw.workspace_transcript(config, workspace, native)
    if not cmw.account_verified(profile, env):
        outcome({"phase": "not_submitted", "reason": "console_subscription_unverified"})
        return
    if acknowledgement:
        if text.lstrip().startswith("/") or any(ord(char) < 32 and char not in "\n\t" for char in text):
            outcome({"phase": "not_submitted", "reason": "console_acknowledgement_input_not_supported"})
        elif transcript.exists() != bool(prior):
            outcome({"phase": "not_submitted", "reason": "console_transcript_selection_changed"})
        elif not console.has_no_resident_writer():
            outcome({"phase": "not_submitted", "reason": "console_acknowledgement_resident_writer_present"})
        else:
            packet = cmw.contextual_packet(start, text)
            # The child keeps the same lease if this collector exits first.
            outcome(cmw.acknowledge(profile, env, native, prior, scope, start, coordinates, packet,
                                    writer_fd=writer_fd))
        return
    controller = start.get("controller") is True
    command_turn = text.lstrip().startswith("/") and "\n" not in text.strip()
    if command_turn and "continuitySeed" in start:
        # A slash command cannot carry the block; it waits for a work turn.
        outcome({"phase": "not_submitted", "reason": "console_continuity_seed_command_turn"})
        return
    packet = text.strip() if command_turn else cmw.contextual_packet(
        {k: v for k, v in start.items() if k != "sessionInstructions"}, text)

    resumed = start.get("resume") if isinstance(start.get("resume"), dict) else {}
    quota_resume = resumed.get("quotaBoundary") is True and resumed.get("sessionId") == native and not command_turn

    try:
        unit_active = console.unit_status().stdout.strip() == "active"
        recorded = console_workspace(console)
        if restart or console.running_session() != native or not unit_active or recorded not in (None, workspace):
            trust_workspace(config, workspace)
            command = launch_command(profile, native, transcript.exists(), console.state, start, controller)
            console.start(command, workspace, env)
            console.session_file().write_text(native)
            (console.state / "workspace").write_text(workspace)
            try:
                console.ready(code_mode=profile.get("codeMode") is True)
            except ValueError as error:
                console.stop()
                outcome({"phase": "not_submitted", "reason": "console_" + re.sub(r"\W+", "_", str(error).lower())})
                return

        ensure_forwarder(console, profile)
        if quota_resume:
            # A living console continues natively at the reset; its forwarder
            # already delivers that reply. Never submit the same work twice.
            if native_continued_after_quota(transcript, native):
                outcome({"phase": "not_submitted", "reason": "console_native_continued_after_quota"})
                return
            if console.working():
                outcome({"phase": "not_submitted", "reason": "console_native_active_after_quota"})
                return
            packet = quota_continuation_packet(packet, transcript)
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
    progress_offered = start.get("progressStream") is True
    # Offer exactly what the SDK worker would for this kind of turn.
    full_access = start.get("humanOriginal") is True or start.get("routedHostAccess") is True
    modes = steer_modes(profile)
    offer_modes = full_access and set(modes.values()) != {"off"}
    cmw.send(coordinates, "prepare_submission", nativeSessionId=native, sessionScope=scope,
             inputAcceptance=True, workAcceptance=True,
             **({"progressStream": True} if progress_offered and full_access else {}),
             **({"workspace": start["workspace"]} if "workspace" in start else {}),
             **({"steering": True, "targetedInterrupt": True} if full_access else {}),
             **({"steerToolCancel": True, "steerModes": modes} if offer_modes else {}))
    decision = cmw.frame(12)
    if not (all(decision.get(k) == v for k, v in coordinates.items())
            and decision.get("type") == "submission_decision" and decision.get("committed") is True):
        outcome({"phase": "not_submitted", "reason": "gateway_submission_not_recorded"})
        return
    steering = decision.get("steering") is True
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
    submitted = []

    def finish(value):
        # Account for every correction written to the console; Gateway returns
        # the rest (including a withheld stop order) to its queue.
        if value.get("phase") == "subscription_limited" or (
                steering and value.get("phase") in ("completed", "interrupted", "uncertain")):
            value = dict(value, steerSubmitted=list(submitted))
            if value["phase"] == "interrupted":
                value["cancelled"] = [sid for sid in submitted if sid not in accepted_steers]
        return outcome(value)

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
    _, event_offset = events_since(console.state, 0)
    (console.state / "transcript-path").write_text(str(transcript))
    (console.state / "turn-active").write_text(start["inputId"])
    screen_before = console.screen()
    console.paste(packet)
    pasted_at = time.monotonic()
    if steering:
        cmw.send(coordinates, "steer_ready")

    root_seen = False
    root_uuid = None
    throttle = None
    throttle_parent = None
    throttle_terminal = False
    work_observed = False
    accepted_steers = set()
    pending_steers = {}
    last_text = ""
    final_answer_id = None
    final_summary_id = None
    transcript_finished_at = None
    stop_seen_at = None
    interrupted = False
    interrupted_at = 0.0
    deadline = time.monotonic() + 6 * 3600
    try:
        while time.monotonic() < deadline:
            # Gateway frames: interrupt, steer, controller replies (via bridge).
            ready = [] if inbox else select.select([sys.stdin] + ([listener] if listener else []), [], [], .5)[0]
            if inbox or sys.stdin in ready:
                message = inbox.pop(0) if inbox else cmw.frame(0)
                if any(message.get(k) != v for k, v in coordinates.items()):
                    raise ValueError("Unexpected Gateway coordinates")
                if message.get("type") == "interrupt" and interruptible:
                    console.key("Escape")
                    interrupted = True
                    interrupted_at = time.monotonic()
                elif message.get("type") == "steer" and steering and len(pending_steers) < STEER_LIMIT:
                    sid = message.get("id")
                    if cmw.canonical_uuid(sid) and isinstance(message.get("text"), str):
                        kind = message.get("kind") if message.get("kind") in ("text", "voice") else "text"
                        mode = modes[kind] if message.get("priority") == "human" and decider else "off"
                        verdict, reason = ("normal", "off") if mode == "off" else steer_intent.classify(
                            message["text"], kind, reactive=mode == "reactive")
                        if mode != "off":
                            log_decision({"steerId": sid, "kind": kind, "outcome": verdict, "reason": reason})
                        if verdict == "stop" and not interrupted:
                            # The explicit interruption, decided by Gateway;
                            # this message then starts the next turn.
                            cmw.send(coordinates, "steer_stop", id=sid, reason=reason)
                            continue
                        steer_packet = f"[Gateway original {sid}]\n{message['text']}"
                        pending_steers[steer_packet] = sid
                        submitted.append(sid)
                        console.paste(steer_packet)
                        if verdict == "urgent" or (mode in ("on", "reactive") and verdict == "normal"):
                            decider.steer(sid)
            if listener is not None and listener in ready:
                bridge.serve()
            for row in journal.poll():
                if decider is not None:
                    decider.observe(row, native)
                prompt = prompt_of(row)
                if prompt is not None:
                    command_name = packet.split()[0] if command_turn else None
                    marker = f"[Gateway original {start['inputId']}]"
                    # Long pastes are stored wrapped in <pasted_content>; match the marker anywhere.
                    if marker in prompt or prompt == packet or (command_turn and (prompt.strip().startswith(packet)
                                            or f"<command-name>{command_name}</command-name>" in prompt)):
                        if not root_seen and observe:
                            cmw.send(coordinates, "input_accepted", nativeSessionId=native)
                        if not root_seen:
                            root_uuid = row.get("uuid")
                        root_seen = True
                    elif (steer_id := next((sid for text_, sid in pending_steers.items()
                                            if text_.split("\n", 1)[0] in prompt), None)) \
                            and steer_id not in accepted_steers:
                        sid = steer_id
                        accepted_steers.add(sid)
                        if decider is not None:
                            decider.accepted(sid)
                        cmw.send(coordinates, "steer_accepted", ids=[sid])
                    elif root_seen and prompt.startswith("Stop hook feedback") and last_text and progress:
                        cmw.send(coordinates, "native_progress",
                                 progress={"kind": "checkpoint", "iteration": 1, "text": last_text[:3000]})
                    stop_seen_at = None
                    final_answer_id = final_summary_id = transcript_finished_at = None
                quota = native_quota_limit(row) if root_seen and row.get("sessionId", native) == native else None
                if quota is not None:
                    throttle, throttle_parent, throttle_terminal = quota, row.get("parentUuid"), False
                elif root_seen and row.get("type") == "assistant" and not row.get("isSidechain") \
                        and not row.get("error"):
                    work_observed = True
                    throttle = None
                if (throttle is not None and row.get("type") == "system" and not row.get("isSidechain")
                        and row.get("subtype") == "turn_duration"):
                    throttle_terminal = True
                if root_seen and row.get("type") == "assistant" and not row.get("isSidechain"):
                    body = text_of(row).strip()
                    if body:
                        last_text = body
                        if progress:
                            cmw.send(coordinates, "native_progress",
                                     progress={"kind": "draft", "text": body[:512]})
                    stop_seen_at = None
                    final_answer_id = None
                    message = row.get("message") or {}
                    if body and row.get("sessionId") == native and message.get("stop_reason") == "end_turn":
                        final_answer_id = row.get("uuid")
                    final_summary_id = transcript_finished_at = None
                if (final_answer_id and row.get("sessionId") == native
                        and row.get("type") == "system" and not row.get("isSidechain")):
                    if row.get("subtype") == "stop_hook_summary" and row.get("parentUuid") == final_answer_id:
                        if row.get("preventedContinuation") is False:
                            final_summary_id = row.get("uuid")
                    elif (final_summary_id and row.get("subtype") == "turn_duration"
                          and row.get("parentUuid") == final_summary_id):
                        transcript_finished_at = time.monotonic()
                if root_seen and command_turn:
                    raw_body = row.get("content", "") if row.get("type") == "system" else (prompt or "")
                    found = re.search(r"<local-command-stdout>(.*?)</local-command-stdout>", raw_body, re.S)
                    if found and found.group(1).strip():
                        last_text = found.group(1).strip()
            if decider is not None and not interrupted:
                decider.tick()
            if command_turn and not root_seen and time.monotonic() - pasted_at > 4 and idle_now(console):
                before_lines = set(screen_before.splitlines())
                panel = [line.rstrip() for line in console.screen().splitlines()
                         if line.strip() and line not in before_lines
                         and not set(line.strip()) <= set("▔─╌━ ")]
                body = "\n".join(panel[-40:])
                console.key("Escape")
                return finish({"phase": "completed", "sessionId": native, "text": body[:65000] or "(no output)"})
            events, event_offset = events_since(console.state, event_offset)
            if os.environ.get("CONSOLE_DEBUG"):
                print(json.dumps({"root": root_seen, "stop": stop_seen_at, "text": bool(last_text),
                                  "offset": journal.offset, "events": len(events)}), file=sys.stderr, flush=True)
            for event in events:
                if event.get("hook_event_name") == "Stop":
                    stop_seen_at = time.monotonic()
                elif event.get("hook_event_name") == "UserPromptSubmit" and root_seen:
                    stop_seen_at = None
            # A native terminal chain can arrive after the separate Stop hook
            # notification was consumed or missed. Side panels are not a reliable
            # completion signal for a normal prompt.
            if throttle is not None and (throttle_terminal or stop_seen_at) and not interrupted:
                # The native turn ended at a subscription limit. Report the
                # typed boundary, never the refusal text as an answer.
                bound = (not work_observed and not submitted and root_uuid is not None
                         and throttle_parent == root_uuid)
                return finish({"phase": "subscription_limited", "sessionId": native, "limit": throttle,
                               "workObserved": work_observed, "terminalObserved": True,
                               "quotaResumeBound": bound})
            finished_at = stop_seen_at or transcript_finished_at
            idle = finished_at is not None or (command_turn and not console.working())
            if root_seen and idle:
                settle = (time.monotonic() - finished_at) if finished_at else 3
                if settle >= 3 and last_text:
                    if interrupted:
                        return finish({"phase": "interrupted", "sessionId": native, "cancelled": []})
                    return finish({"phase": "completed", "sessionId": native,
                                    "text": last_text[:65000]})
            if interrupted and time.monotonic() - interrupted_at > 3 and (stop_seen_at or not console.working()):
                return finish({"phase": "interrupted", "sessionId": native, "cancelled": []})
            if not console.server_alive():
                return finish({"phase": "uncertain", "sessionId": native, "reason": "console_exited"})
        return finish({"phase": "uncertain", "sessionId": native, "reason": "console_turn_deadline"})
    finally:
        try:
            size = transcript.stat().st_size if transcript.exists() else 0
            (console.state / "forward-from").write_text(str(size))
            (console.state / "turn-active").unlink()
        except FileNotFoundError:
            pass
        if listener:
            listener.close()
            try:
                sock.unlink()
            except FileNotFoundError:
                pass


if __name__ == "__main__":
    try:
        if len(sys.argv) != 3 or sys.argv[1] not in {"--profile", "--check-profile", "--terminal-receipt"}:
            raise ValueError("Select an owner console profile")
        if sys.argv[1] == "--terminal-receipt":
            profile, _ = load_profile(sys.argv[2])
            request = cmw.frame(5)
            known = {"inputId", "sessionId", "workspace"}
            if set(request) != known or not all(cmw.canonical_uuid(request.get(key)) for key in ("inputId", "sessionId")) \
                    or request.get("workspace") != profile["workspace"]:
                raise ValueError("Terminal receipt does not match the selected console")
            cfg = profile.get("configurationDirectory", str(Path(profile["home"]) / ".claude"))
            path = cmw.workspace_transcript(cfg, profile["workspace"], request["sessionId"])
            print(json.dumps(retained_terminal_receipt(path, request["sessionId"], request["inputId"])))
        elif sys.argv[1] == "--check-profile":
            profile, _ = load_profile(sys.argv[2])
            cfg = profile.get("configurationDirectory")
            env = dict(cmw.launcher.environment(False, cfg), HOME=profile["home"])
            if not cmw.account_verified(profile, env):
                raise ValueError("Console subscription unverified")
        else:
            main(sys.argv[2])
    except (OSError, ValueError, KeyError, TimeoutError, subprocess.SubprocessError):
        sys.exit(1)
