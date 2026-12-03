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
import socket
import stat
import subprocess
import sys
import time
from pathlib import Path

_spec = importlib.util.spec_from_file_location("code_mode_worker", Path(__file__).with_name("code-mode-worker.py"))
cmw = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(cmw)

SCHEMA = cmw.SCHEMA
STATE_ROOT = Path.home() / ".local/state/dm-claude-console"
WORKING_MARKERS = ("esc to interrupt", "esc to cancel")
STEER_LIMIT = 8


def load_profile(path):
    raw = cmw.private_bytes(path)
    profile = json.loads(raw)
    required = {"binary", "home", "workspace", "topicId", "model", "subscriptionEmail", "body"}
    optional = {"configurationDirectory", "sharedDmk", "effort", "codeMode", "forward",
                "sharedSkillsDirectory", "matrixFoundation", "matrixMessaging", "matrixStatusCommand"}
    if required - profile.keys() or profile.keys() - required - optional:
        raise ValueError("Invalid console profile")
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
        while self.tmux("ls", check=False, capture=True).returncode not in (0, 1) or not Path(
                f"/tmp/tmux-{os.getuid()}/{self.name}").exists():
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
        run_turn(profile, scope, config, env, start, coordinates, outcome, console, acknowledgement, lease.fileno())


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
    packet = text.strip() if command_turn else cmw.contextual_packet(
        {k: v for k, v in start.items() if k != "sessionInstructions"}, text)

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
    progress_offered = start.get("progressStream") is True
    # Offer exactly what the SDK worker would for this kind of turn.
    full_access = start.get("humanOriginal") is True or start.get("routedHostAccess") is True
    cmw.send(coordinates, "prepare_submission", nativeSessionId=native, sessionScope=scope,
             inputAcceptance=True, workAcceptance=True,
             **({"progressStream": True} if progress_offered and full_access else {}),
             **({"workspace": start["workspace"]} if "workspace" in start else {}),
             **({"steering": True, "targetedInterrupt": True} if full_access else {}))
    decision = cmw.frame(12)
    if not (all(decision.get(k) == v for k, v in coordinates.items())
            and decision.get("type") == "submission_decision" and decision.get("committed") is True):
        outcome({"phase": "not_submitted", "reason": "gateway_submission_not_recorded"})
        return
    steering = decision.get("steering") is True
    interruptible = decision.get("targetedInterrupt") is True
    progress = progress_offered and decision.get("progressStream") is True
    observe = decision.get("observeAcceptance") is True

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
                        steer_packet = f"[Gateway original {sid}]\n{message['text']}"
                        pending_steers[steer_packet] = sid
                        console.paste(steer_packet)
            if listener is not None and listener in ready:
                bridge.serve()
            for row in journal.poll():
                prompt = prompt_of(row)
                if prompt is not None:
                    command_name = packet.split()[0] if command_turn else None
                    marker = f"[Gateway original {start['inputId']}]"
                    # Long pastes are stored wrapped in <pasted_content>; match the marker anywhere.
                    if marker in prompt or prompt == packet or (command_turn and (prompt.strip().startswith(packet)
                                            or f"<command-name>{command_name}</command-name>" in prompt)):
                        if not root_seen and observe:
                            cmw.send(coordinates, "input_accepted", nativeSessionId=native)
                        root_seen = True
                    elif (steer_id := next((sid for text_, sid in pending_steers.items()
                                            if text_.split("\n", 1)[0] in prompt), None)) \
                            and steer_id not in accepted_steers:
                        sid = steer_id
                        accepted_steers.add(sid)
                        cmw.send(coordinates, "steer_accepted", ids=[sid])
                    elif root_seen and prompt.startswith("Stop hook feedback") and last_text and progress:
                        cmw.send(coordinates, "native_progress",
                                 progress={"kind": "checkpoint", "iteration": 1, "text": last_text[:3000]})
                    stop_seen_at = None
                    final_answer_id = final_summary_id = transcript_finished_at = None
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
            if command_turn and not root_seen and time.monotonic() - pasted_at > 4 and idle_now(console):
                before_lines = set(screen_before.splitlines())
                panel = [line.rstrip() for line in console.screen().splitlines()
                         if line.strip() and line not in before_lines
                         and not set(line.strip()) <= set("▔─╌━ ")]
                body = "\n".join(panel[-40:])
                console.key("Escape")
                return outcome({"phase": "completed", "sessionId": native, "text": body[:65000] or "(no output)"})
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
            finished_at = stop_seen_at or transcript_finished_at
            idle = finished_at is not None or (command_turn and not console.working())
            if root_seen and idle:
                settle = (time.monotonic() - finished_at) if finished_at else 3
                if settle >= 3 and last_text:
                    if interrupted:
                        return outcome({"phase": "interrupted", "sessionId": native, "cancelled": []})
                    return outcome({"phase": "completed", "sessionId": native,
                                    "text": last_text[:65000]})
            if interrupted and time.monotonic() - interrupted_at > 3 and (stop_seen_at or not console.working()):
                return outcome({"phase": "interrupted", "sessionId": native, "cancelled": []})
            if not console.server_alive():
                return outcome({"phase": "uncertain", "sessionId": native, "reason": "console_exited"})
        return outcome({"phase": "uncertain", "sessionId": native, "reason": "console_turn_deadline"})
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
