#!/usr/bin/env python3
"""Correlate an isolated PTY fixture with the Gateway worker wire protocol."""
import base64
from datetime import datetime, timezone
import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import select
import shlex
import socket
import stat
import subprocess
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import threading
import unittest
from unittest.mock import patch
import time
from uuid import UUID, uuid4, uuid5


WORKER = Path(__file__).with_name("code-mode-worker.py")
CONSOLE = Path(__file__).with_name("console-worker.py")
SCHEMA = "daimon-gateway.claude-turn/v2"
FIXTURE = r'''
import json, os, re, subprocess, sys, tty
from pathlib import Path
from uuid import uuid4

if sys.argv[1:3] == ["auth", "status"]:
    print(json.dumps(dict(loggedIn=True, authMethod="claude.ai", apiProvider="firstParty",
                          email="fixture@example.invalid")))
    raise SystemExit
if "--print" in sys.argv:
    assert os.environ["CLAUDE_CODE_EXPERIMENTAL_CODE_MODE"] == "0"
    assert not any(flag in sys.argv for flag in ("--mcp-config", "--dangerously-skip-permissions"))
    assert "--disable-slash-commands" in sys.argv and "--no-chrome" in sys.argv
    assert sys.argv[sys.argv.index("--tools") + 1] == "Read,Glob,Grep"
    assert json.loads(sys.argv[sys.argv.index("--settings") + 1])["disableAllHooks"]
    flag = "--resume" if "--resume" in sys.argv else "--session-id"
    native = sys.argv[sys.argv.index(flag) + 1]
    text = sys.stdin.read()
    assert "[attributed session context]" in text and "Fixture only" in text
    workspace = os.getcwd()
    project = re.sub(r"[^A-Za-z0-9-]", "-", workspace)
    path = Path.home() / ".claude" / "projects" / project / (native + ".jsonl")
    assert path.exists() == (flag == "--resume")
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a") as out:
        out.write(json.dumps(dict(sessionId=native, cwd=workspace, type="user",
                                  message={"role":"user","content":text})) + "\n")
    print(json.dumps(dict(type="result", subtype="success", is_error=False, session_id=native,
                          structured_output=dict(message="I can inspect the fixture.", question=None),
                          usage={"input_tokens":2, "output_tokens":3})))
    raise SystemExit
native = sys.argv[2]
workspace = os.getcwd()
project = re.sub(r"[^A-Za-z0-9-]", "-", workspace)
path = Path.home() / ".claude" / "projects" / project / (native + ".jsonl")
tty.setraw(0)
os.write(1, b"Code Mode (experimental) is on\r\ndon\'t ask on\r\n")
received = b""
while not received.endswith(b"\r"):
    received += os.read(0, 4096)
assert received.startswith(b"\x1b[200~") and received.endswith(b"\x1b[201~\r")
original = received[6:-7].decode()
if "interrupt-before-result" in original:
    (Path(workspace) / "synthetic-submitted").touch()
    assert os.read(0, 1) == b"\x1b"
    (Path(workspace) / "synthetic-interrupt").touch()
    raise SystemExit
answer_text = "Receipt verified"
if "--mcp-config" in sys.argv:
    config = json.loads(Path(sys.argv[sys.argv.index("--mcp-config") + 1]).read_text())["mcpServers"]
    gateway = config["gateway"]
    assert "fixture-file" in original and "fixture-startup-context" in original
    assert "fixture-standing-identity" in sys.argv
    endpoint = [gateway["command"], *gateway["args"]]
    commands = [{"jsonrpc": "2.0", "id": 1, "method": "initialize"},
                {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
                {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                 "params": {"name": "interaction_controller",
                            "arguments": {"operation": "capabilities", "arguments": {}}}}]
    raw = "".join(json.dumps(x) + "\n" for x in commands)
    results = subprocess.check_output(endpoint, input=raw, text=True, timeout=8)
    init, listing, reply = map(json.loads, results.splitlines())
    assert init["result"]["capabilities"] == {"tools": {}}
    assert listing["result"]["tools"][0]["name"] == "interaction_controller"
    answer_text = reply["result"]["content"][0]["text"]
    assert not reply["result"]["isError"]
keys = dict(sessionId=native, cwd=workspace, isSidechain=False)
root, answer, decoy = [str(uuid4()) for _ in range(3)]
rows = [
    dict(**keys, uuid=root, type="user", message={"role":"user","content":original}),
    dict(**keys, uuid=decoy, type="assistant", parentUuid=None, requestId="decoy",
         message={"stop_reason":"end_turn","content":[{"type":"text","text":"WRONG"}]}),
    dict(**keys, uuid=answer, type="assistant", parentUuid=root, requestId="fixture",
         message={"stop_reason":"end_turn","usage":{"input_tokens":2,"output_tokens":4},
                  "content":[{"type":"text","text":answer_text}]}),
]
path.parent.mkdir(parents=True, exist_ok=True)
with path.open("a") as out:
    out.write("".join(json.dumps(row) + "\n" for row in rows))
while True:
    os.read(0, 4096)
'''


def read(child):
    if not select.select([child.stdout], [], [], 8)[0]:
        raise AssertionError("Worker did not produce a frame")
    return json.loads(child.stdout.readline())


def send(child, value):
    child.stdin.write((json.dumps(value) + "\n").encode())
    child.stdin.flush()


class Worker(unittest.TestCase):
    def test_a_code_mode_session_keeps_code_mode_when_the_profile_turns_it_off(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with TemporaryDirectory(prefix="claude-console-mode-") as root:
            native = str(uuid4())
            path = Path(root) / "native.jsonl"
            off, on = {"codeMode": False}, {}
            # No transcript yet: a fresh session follows the profile.
            self.assertFalse(module.session_code_mode(off, path, native))
            self.assertTrue(module.session_code_mode(on, path, native))
            path.write_text(json.dumps({"sessionId": native, "type": "repl-mode", "replMode": True}) + "\n")
            # Resuming it with Code Mode off makes Claude exit, so it keeps Code Mode.
            self.assertTrue(module.session_code_mode(off, path, native))
            path.write_text(json.dumps({"sessionId": native, "type": "repl-mode", "replMode": False}) + "\n")
            self.assertFalse(module.session_code_mode(off, path, native))
            # Another session's rows are not evidence.
            self.assertFalse(module.session_code_mode(off, path, str(uuid4())))

    def test_console_config_follows_the_serving_release_through_a_stable_link(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        release = str(CONSOLE.resolve().parent)
        with TemporaryDirectory(prefix="claude-console-config-") as root:
            state = Path(root) / "console"
            state.mkdir()
            old = Path(root) / "old-release"
            old.mkdir()
            # A console launched by an earlier rollout points at that release.
            os.symlink(old, state / "adapter")
            profile = {"home": root, "body": {"beingRef": "being"}, "matrixStatusCommand": ["/bin/true"]}
            module.refresh_console_config(SimpleNamespace(state=state), profile)
            link = state / "adapter"
            self.assertEqual(os.readlink(link), release)
            servers = json.loads((state / "mcp.json").read_text())["mcpServers"]
            # The controller server is present even though no turn granted it yet.
            self.assertEqual(servers["gateway"]["args"],
                             ["-B", str(link / "code-mode-mcp.py"), str(state / "controller.sock")])
            self.assertEqual(servers["matrix"]["args"][1], str(link / "console-status-mcp.py"))
            hooks = json.loads((state / "settings.json").read_text())["hooks"]
            self.assertIn(str(link / "console-hook.py"), hooks["Stop"][0]["hooks"][0]["command"])
            status_line = json.loads((state / "settings.json").read_text())["statusLine"]["command"]
            self.assertIn(str(link / "console-statusline.py"), status_line)
            written = (state / "mcp.json").read_text() + (state / "settings.json").read_text()
            self.assertNotIn(release, written)
            self.assertNotIn(str(old), written)
            self.assertEqual([path.name for path in state.iterdir() if path.name.startswith(".adapter")], [])
            # Idempotent within a release; launch writes the same stable form.
            args, _ = module.mcp_config(profile, state)
            self.assertEqual(args, ["--mcp-config", str(state / "mcp.json")])
            self.assertEqual(os.readlink(link), release)

    def test_console_session_goal_reaches_the_turn_controller(self):
        """session_goal in Code Mode and the console forwards one bounded goal call."""
        server = Path(__file__).with_name("code-mode-mcp.py")
        request = [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
            {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
             "params": {"name": "session_goal",
                        "arguments": {"action": "set", "condition": "Keep the fixture green"}}},
            {"jsonrpc": "2.0", "id": 4, "method": "tools/call",
             "params": {"name": "session_goal", "arguments": {"action": "stop"}}},
        ]
        payload = "".join(json.dumps(item) + "\n" for item in request).encode()
        with TemporaryDirectory(prefix="claude-console-goal-") as root:
            sock = Path(root) / "controller.sock"
            listener = socket.socket(socket.AF_UNIX)
            listener.bind(str(sock))
            listener.listen(1)
            received = []

            def answer():
                connection, _ = listener.accept()
                with connection, connection.makefile("rb") as source:
                    received.append(json.loads(source.readline()))
                    connection.sendall(json.dumps({"isError": False, "content": [
                        {"type": "text", "text": '{"kind":"local_session_request"}'}]}).encode() + b"\n")

            thread = threading.Thread(target=answer)
            thread.start()
            try:
                done = subprocess.run(["python3", "-B", str(server), str(sock)], input=payload,
                                      capture_output=True, timeout=10, check=True)
            finally:
                thread.join(5)
                listener.close()
            init, listing, goal, invalid = map(json.loads, done.stdout.splitlines())
            names = [tool["name"] for tool in listing["result"]["tools"]]
            self.assertEqual(names, ["interaction_controller", "session_goal"])
            self.assertEqual(received, [{"operation": "session_goal",
                                         "arguments": {"action": "set", "condition": "Keep the fixture green"}}])
            self.assertFalse(goal["result"]["isError"])
            self.assertTrue(invalid["result"]["isError"])

    def test_console_controller_reports_no_open_turn_as_not_sent(self):
        server = Path(__file__).with_name("code-mode-mcp.py")
        request = [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/call",
             "params": {"name": "interaction_controller", "arguments": {"operation": "capabilities"}}},
        ]
        payload = "".join(json.dumps(item) + "\n" for item in request).encode()
        with TemporaryDirectory(prefix="claude-console-controller-") as root:
            sock = Path(root) / "controller.sock"
            absent = subprocess.run(["python3", "-B", str(server), str(sock)], input=payload,
                                    capture_output=True, timeout=10, check=True)
            result = json.loads(absent.stdout.splitlines()[1])["result"]
            self.assertTrue(result["isError"])
            self.assertIn("nothing was sent", result["content"][0]["text"])
            # A socket left by an ended turn refuses the call: also not sent.
            stale = socket.socket(socket.AF_UNIX)
            stale.bind(str(sock))
            stale.close()
            refused = subprocess.run(["python3", "-B", str(server), str(sock)], input=payload,
                                     capture_output=True, timeout=10, check=True)
            self.assertIn("nothing was sent",
                          json.loads(refused.stdout.splitlines()[1])["result"]["content"][0]["text"])
            sock.unlink()
            # An open turn relays the call and its reply.
            listener = socket.socket(socket.AF_UNIX)
            listener.bind(str(sock))
            listener.listen(1)
            seen = []

            def answer():
                connection, _ = listener.accept()
                with connection, connection.makefile("rb") as source:
                    seen.append(json.loads(source.readline()))
                    connection.sendall(json.dumps({"isError": False, "content": [
                        {"type": "text", "text": "catalog"}]}).encode() + b"\n")
            thread = threading.Thread(target=answer)
            thread.start()
            served = subprocess.run(["python3", "-B", str(server), str(sock)], input=payload,
                                    capture_output=True, timeout=10, check=True)
            thread.join(5)
            listener.close()
            self.assertEqual(seen, [{"operation": "capabilities", "arguments": {}}])
            self.assertEqual(json.loads(served.stdout.splitlines()[1])["result"],
                             {"isError": False, "content": [{"type": "text", "text": "catalog"}]})

    def test_console_counts_the_latest_usage_for_each_native_request(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        native, first, final = (str(uuid4()) for _ in range(3))
        rows = [
            dict(type="assistant", sessionId=native, requestId="one", uuid=first,
                 message={"usage": {"input_tokens": 2, "output_tokens": 1}}),
            dict(type="assistant", sessionId=native, requestId="one", uuid=final,
                 message={"usage": {"input_tokens": 2, "output_tokens": 5,
                                    "cache_read_input_tokens": 7}}),
        ]
        self.assertEqual(module.turn_usage(rows, native),
                         {"resultId": final, "inputTokens": 2, "outputTokens": 5,
                          "cacheReadInputTokens": 7, "cacheCreationInputTokens": 0})

    def composer_fixture(self, module, console, draft, *, working=False, clears=True,
                         cancel_clears=False, cancel_clears_on_second=False, attached=False, attaches_after_escape=False,
                         repaint_after_escape=False):
        """A console whose composer holds DRAFT. Escape twice empties it when
        CLEARS (Claude Code's clear), Escape while working would interrupt;
        tmux pastes append a label and Enter submits the whole composer.
        Returns (paste result, keys pressed, submitted composers)."""
        clock = [0.0]
        state = {"composer": draft, "escapes": 0, "keys": [], "submitted": [], "pastes": 0}
        sep = "─" * 40

        def screen():
            if repaint_after_escape and state["escapes"]:
                return "history\n❯ "
            spinner = "✻ Thinking…\n" if working else ""
            return f"header\n{spinner}{sep}\n❯ {state['composer']}\n{sep}\n  ⏵⏵ bypass permissions on"

        def tmux(*args, **_kwargs):
            if args[0] == "paste-buffer":
                state["pastes"] += 1
                state["composer"] += f"[Pasted text #{state['pastes'] + 1} +2 lines]"

        def key(name):
            state["keys"].append(name)
            if name == "Escape":
                self.assertFalse(working, "Escape on a working console interrupts it")
                state["escapes"] += 1
                if state["escapes"] == 2 and clears:
                    state["composer"] = ""
            elif name == "C-c":
                self.assertFalse(working or attached)
                state.setdefault("cancel_times", []).append(clock[0])
                if len(state["cancel_times"]) == 2:
                    self.assertGreaterEqual(state["cancel_times"][1] - state["cancel_times"][0], 5)
                if cancel_clears or (cancel_clears_on_second and len(state["cancel_times"]) == 2):
                    state["composer"] = ""
            elif name == "Enter":
                if state["composer"]:
                    state["submitted"].append(state["composer"])
                state["composer"] = ""

        def sleep(seconds):
            clock[0] += seconds

        with (
            patch.object(console, "screen", side_effect=screen),
            patch.object(console, "tmux", side_effect=tmux),
            patch.object(console, "key", side_effect=key),
            patch.object(console, "attached_clients", side_effect=lambda: int(
                attached or attaches_after_escape and bool(state["escapes"]))),
            patch.object(module.time, "sleep", side_effect=sleep),
            patch.object(module.time, "monotonic", side_effect=lambda: clock[0]),
        ):
            result = console.paste("[Gateway original fixture]\nWork.")
        return result, state["keys"], state["submitted"]

    def test_console_clears_a_stale_draft_before_pasting(self):
        # Eko topic 68627, 2026-12-10: an old draft stayed in the composer and
        # every paste after it failed with console_draft_unconfirmed. Before,
        # an unsent paste label was also submitted together with the new input.
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        console = module.Console.__new__(module.Console)
        with TemporaryDirectory() as directory:
            console.state = Path(directory)
            # An empty composer is never touched: a double Escape there opens
            # Claude Code's rewind menu.
            self.assertEqual(self.composer_fixture(module, console, ""),
                             (True, ["Enter"], ["[Pasted text #2 +2 lines]"]))
            self.assertFalse((console.state / module.CLEARED_DRAFTS).exists())
            # A stale paste label or typed text is cleared, then only the new
            # paste is submitted, once. The cleared text stays in private state.
            for stale in ("[Pasted text #1 +2 lines]", "seguí con lo de ayer\n  y después"):
                result, keys, submitted = self.composer_fixture(module, console, stale)
                self.assertEqual((result, keys, submitted),
                                 (True, ["Escape", "Escape", "Enter"], ["[Pasted text #2 +2 lines]"]))
            kept = [json.loads(line)["draft"]
                    for line in (console.state / module.CLEARED_DRAFTS).read_text().splitlines()]
            self.assertEqual(kept, ["[Pasted text #1 +2 lines]", "seguí con lo de ayer\n  y después"])
            self.assertEqual(stat.S_IMODE((console.state / module.CLEARED_DRAFTS).stat().st_mode), 0o600)
            # A draft that does not clear refuses the paste: nothing is pasted
            # over it and nothing is submitted.
            result, keys, submitted = self.composer_fixture(module, console, "old", clears=False)
            self.assertEqual((result, keys, submitted), (False, ["Escape", "Escape", "C-c", "C-c"], []))
            self.assertEqual(
                self.composer_fixture(module, console, "old", clears=False, cancel_clears=True),
                (True, ["Escape", "Escape", "C-c", "Enter"], ["[Pasted text #2 +2 lines]"]),
            )
            self.assertEqual(
                self.composer_fixture(module, console, "old", clears=False, cancel_clears_on_second=True),
                (True, ["Escape", "Escape", "C-c", "C-c", "Enter"], ["[Pasted text #2 +2 lines]"]),
            )
            self.assertEqual(
                self.composer_fixture(module, console, "human draft", attached=True),
                (False, [], []),
            )
            self.assertEqual(
                self.composer_fixture(module, console, "old", attaches_after_escape=True),
                (False, ["Escape"], []),
            )
            self.assertEqual(
                self.composer_fixture(module, console, "old", repaint_after_escape=True),
                (False, ["Escape"], []),
            )
            # A working console keeps its composer: no Escape, which would
            # interrupt it; neither the old draft nor a new paste is sent.
            self.assertEqual(self.composer_fixture(module, console, "queued", working=True),
                             (False, [], []))

    def paste_fixture(self, module, console, draft_before, after_paste, enters_dropped, *, repaint=None):
        """A composer that shows the paste once tmux pasted it and drops the
        first `enters_dropped` Enters (a console still settling after a
        restart). Returns the Enter count and whether the text was submitted
        more than once."""
        clock = [0.0]
        state = {"pasted": False, "enters": 0, "submitted": 0}

        def screen():
            if not state["pasted"]:
                return draft_before
            if state["submitted"]:
                return repaint.pop(0) if repaint else "header\n❯ \n  ? for shortcuts"
            return after_paste

        def tmux(*args, **_kwargs):
            if args[0] == "paste-buffer":
                state["pasted"] = True

        def key(name):
            self.assertEqual(name, "Enter")
            state["enters"] += 1
            # Only the composer's own text is submitted; Enter on an empty
            # composer submits nothing.
            if state["enters"] > enters_dropped and state["pasted"] and not state["submitted"]:
                state["submitted"] += 1

        def sleep(seconds):
            clock[0] += seconds

        with (
            patch.object(console, "screen", side_effect=screen),
            patch.object(console, "tmux", side_effect=tmux),
            patch.object(console, "key", side_effect=key),
            patch.object(module.time, "sleep", side_effect=sleep),
            patch.object(module.time, "monotonic", side_effect=lambda: clock[0]),
        ):
            result = console.paste("[Gateway original fixture]\nWork.")
        return result, state["enters"], state["submitted"]

    def test_console_retries_enter_until_the_paste_leaves_the_composer(self):
        # 2026-12-08: after a restart a console kept pasted text in its prompt,
        # never submitted, until one more Enter resumed it.
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        console = module.Console.__new__(module.Console)
        empty, pasted = "header\n❯ \n  ? for shortcuts", "header\n❯ [Pasted text #1 +2 lines]\n  ? for shortcuts"
        with TemporaryDirectory() as directory:
            console.state = Path(directory)
            # Accepted at once: one Enter.
            self.assertEqual(self.paste_fixture(module, console, empty, pasted, 0), (True, 1, 1))
            # The first Enter is lost: retried once, submitted once.
            self.assertEqual(self.paste_fixture(module, console, empty, pasted, 1), (True, 2, 1))
            # Every Enter is lost: bounded, and reported unconfirmed.
            self.assertEqual(
                self.paste_fixture(module, console, empty, pasted, 99),
                (False, module.PASTE_SUBMIT_ATTEMPTS, 0))
            # A repaint without the composer is not read as a submission, and a
            # slow repaint never makes a second Enter submit the text again.
            self.assertEqual(
                self.paste_fixture(module, console, empty, pasted, 0,
                                   repaint=["header\n"] * 2 + [pasted] * 10 + [empty]),
                (True, 2, 1))
            # A short paste shown inline counts by its visible first line.
            inline = "header\n❯ [Gateway original fixture] Work.\n  ? for shortcuts"
            self.assertEqual(self.paste_fixture(module, console, empty, inline, 1), (True, 2, 1))

    def test_console_original_observation_refuses_incomplete_history(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        native = str(uuid4())
        original = str(uuid4())
        with TemporaryDirectory() as directory:
            transcript = Path(directory) / "native.jsonl"
            row = {"sessionId": native, "type": "user", "message": {"content": "first   prompt"}}
            transcript.write_text(json.dumps(row) + "\n")
            transcript.chmod(0o600)
            found = module.observe_original_in_transcript(transcript, native, original, "first prompt")
            self.assertEqual(found["state"], "original_found")
            missing = module.observe_original_in_transcript(transcript, native, original, "later prompt")
            self.assertEqual(missing["state"], "original_not_observed")
            self.assertEqual(missing["transcriptSha256"], hashlib.sha256(transcript.read_bytes()).hexdigest())
            changed_at = transcript.stat().st_mtime_ns // 1_000_000_000
            with self.assertRaisesRegex(ValueError, "changed since the host reboot"):
                module.observe_original_in_transcript(
                    transcript, native, original, "later prompt", before_boot=changed_at)
            self.assertEqual(module.observe_original_in_transcript(
                transcript, native, original, "later prompt", before_boot=changed_at + 1)["state"],
                "original_not_observed")
            transcript.write_text(json.dumps(row))
            with self.assertRaises(ValueError):
                module.observe_original_in_transcript(transcript, native, original, "later prompt")

    def test_console_lifecycle_checks_writer_draft_clients_and_confirmed_exit(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        native = str(uuid4())
        profile = {"topicId": "1", "workspace": "/fixture"}
        request = {"sessionId": native, "workspace": "/fixture", "action": "health"}
        with TemporaryDirectory() as directory:
            state = Path(directory)
            transcript = state / "native.jsonl"
            transcript.touch()
            screen = "─" * 20 + "\n❯ \n" + "─" * 20
            console = SimpleNamespace(
                state=state, has_no_resident_writer=lambda: False,
                owned_server=lambda: True, running_session=lambda: native,
                screen=lambda: screen, attached_clients=lambda: 0,
            )
            with (
                patch.object(module, "Console", return_value=console),
                patch.object(module, "selected_config", return_value=directory) as account,
                patch.object(module.cmw, "workspace_transcript", return_value=transcript),
            ):
                check = lambda action="health": module.lifecycle_console(profile, {**request, "action": action})
                with (state / "writer.lock").open("a") as lease:
                    fcntl.flock(lease, fcntl.LOCK_EX)
                    self.assertEqual(check()["reason"], "console_writer_busy")
                with patch.object(console, "has_no_resident_writer", return_value=True):
                    self.assertEqual(check()["state"], "not_live")
                account.assert_not_called()
                self.assertEqual(check()["state"], "ready")
                account.assert_called_once_with(profile, native, read_only=True)
                with patch.object(console, "screen", return_value=screen.replace("❯ ", "❯ draft")):
                    self.assertEqual(check("park")["reason"], "console_composer_not_ready")
                with patch.object(console, "attached_clients", return_value=None):
                    self.assertEqual(check("park")["reason"], "console_has_client")
                (state / "turn-active").touch()
                self.assertEqual(check("park")["reason"], "console_turn_unsettled")
                (state / "turn-active").unlink()
                with (
                    patch.object(console, "stop", create=True) as stop,
                    patch.object(console, "has_no_resident_writer", side_effect=[False, True]),
                ):
                    self.assertEqual(check("park")["state"], "parked")
                    stop.assert_called_once()

    def test_console_inventory_counts_only_active_exact_console_units(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        self.assertEqual(module.resident_console_ids("\n".join([
            "dm-claude-console-10.service loaded active running console",
            "dm-claude-console-2.service loaded active running console",
            "dm-claude-console-10.service loaded active running console",
            "dm-claude-console-7.service loaded inactive dead console",
            "dm-claude-console-3.service.bak loaded active running other",
            "dm-native-worker-6.service loaded active running worker",
        ])), ["2", "10"])

    def test_console_confirms_code_mode_only_when_selected(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        console = module.Console.__new__(module.Console)
        dialog = "Code Mode (experimental)\n❯ No, start without it\n  Yes, turn on Code Mode\n"
        with (
            patch.object(console, "screen", return_value=dialog),
            patch.object(console, "key") as key,
        ):
            with self.assertRaisesRegex(ValueError, "Unexpected Code Mode"):
                console.ready()
            key.assert_not_called()
        with (
            patch.object(console, "screen", side_effect=[
                dialog.replace("❯", ""), dialog, dialog.replace("❯", ""), "❯\nshift+tab",
            ]),
            patch.object(console, "key") as key,
            patch.object(module.time, "sleep"),
        ):
            self.assertTrue(console.ready(code_mode=True))
            self.assertEqual([call.args for call in key.call_args_list], [("Down",), ("Enter",)])

    def test_original_paste_retries_only_before_enter_or_observes_native_receipt(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        native, original, root = (str(uuid4()) for _ in range(3))
        packet = f"[Gateway original {original}]\nFixture."
        with TemporaryDirectory() as directory:
            transcript = Path(directory) / "native.jsonl"
            console = module.Console.__new__(module.Console)
            console.paste_reached_enter = False
            with (patch.object(console, "paste", side_effect=[False, True]) as paste,
                  patch.object(console, "screen", return_value="❯ "),
                  patch.object(console, "attached_clients", return_value=0)):
                self.assertEqual(module.original_paste(console, packet, transcript, native, original), "submitted")
                self.assertEqual(paste.call_count, 2)
            console.paste_reached_enter = True
            with patch.object(console, "paste", return_value=False) as paste:
                self.assertEqual(module.original_paste(console, packet, transcript, native, original), "uncertain")
                paste.assert_called_once()
            row = {"type": "user", "sessionId": native, "uuid": root,
                   "message": {"content": f'<pasted_content id="test">\n{packet}\n</pasted_content>'}}
            transcript.write_text(json.dumps({**row, "isMeta": True}) + "\n")
            with self.assertRaises(ValueError):
                module.retained_input_receipt(transcript, native, original)
            transcript.write_text(json.dumps(row) + "\n")
            with patch.object(console, "paste", return_value=False) as paste:
                self.assertEqual(module.original_paste(console, packet, transcript, native, original), "submitted")
                paste.assert_called_once()

    def test_goal_correction_reply_settles_while_the_goal_continues(self):
        # A correction answered inside a running native goal is released as soon
        # as Claude confirms the goal continues, never held until the goal ends.
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        console = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(console)
        native, correction = str(uuid4()), str(uuid4())
        condition = "Finish the synthetic goal."
        packet = f"[Gateway original {correction}]\nCheck-in: is the synthetic goal still waiting?"

        def journal(met=False, goal=condition):
            prompt, answer, feedback, status, summary = [str(uuid4()) for _ in range(5)]
            reply = f"[Gateway reply {correction}]\nStill working.\n[Gateway end reply {correction}]"
            return answer, [
                dict(type="user", uuid=prompt, parentUuid=str(uuid4()), message={"content": packet}),
                dict(type="assistant", uuid=answer, parentUuid=prompt, requestId="req_fixture",
                     message={"content": [{"type": "text", "text": reply}], "stop_reason": "end_turn"}),
                dict(type="user", uuid=feedback, parentUuid=answer, isMeta=True,
                     message={"content": "Stop hook feedback: the goal is not met yet."}),
                dict(type="attachment", uuid=status, parentUuid=feedback,
                     attachment={"type": "goal_status", "met": met, "condition": goal}),
                dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=status,
                     preventedContinuation=False),
            ]

        answer, rows = journal()
        observer = console.GoalCorrectionReply()
        seen = [observer.observe(dict(sessionId=native, **row), native, condition, {packet: correction})
                for row in rows]
        self.assertEqual(seen[:-1], [None] * 4)
        self.assertEqual(seen[-1], (correction, answer, "Still working."))
        # A met goal or another goal is the turn's end, not a live correction reply.
        for met, goal in ((True, condition), (False, "Another goal.")):
            observer = console.GoalCorrectionReply()
            _, rows = journal(met, goal)
            self.assertEqual([observer.observe(dict(sessionId=native, **row), native, condition,
                                               {packet: correction}) for row in rows], [None] * 5)

    def test_a_human_message_steered_into_any_turn_is_answered_at_the_tool_boundary(self):
        # An encargo, a return or the human's own work: the human's message is
        # answered in the turn and released when the next tool result arrives.
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        console = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(console)
        native, correction = str(uuid4()), str(uuid4())
        packet = f"[Gateway original {correction}]\ncomo va? recibiste el encargo?"
        instructions = console.steer_reply_instructions(correction, goal=False)
        self.assertIn("one or two sentences", instructions)
        self.assertIn("in the human's language", instructions)
        self.assertIn(f"[Gateway reply {correction}]", instructions)
        self.assertIn("continue the current work", instructions)
        self.assertNotIn("native goal", instructions)
        self.assertIn("native goal", console.steer_reply_instructions(correction, goal=True))
        prompt, answer, call, result = [str(uuid4()) for _ in range(4)]
        reply = f"[Gateway reply {correction}]\nSí, lo estoy laminando. ¿Sigo?\n[Gateway end reply {correction}]"
        rows = [
            dict(type="user", uuid=prompt, parentUuid=str(uuid4()), message={"content": packet}),
            dict(type="assistant", uuid=answer, parentUuid=prompt, requestId="req_fixture",
                 message={"content": [{"type": "text", "text": reply}], "stop_reason": "tool_use"}),
            dict(type="assistant", uuid=call, parentUuid=answer, requestId="req_fixture",
                 message={"content": [{"type": "tool_use", "id": "toolu_fixture", "name": "Bash"}],
                          "stop_reason": "tool_use"}),
            dict(type="user", uuid=result, parentUuid=call,
                 message={"content": [{"type": "tool_result", "tool_use_id": "toolu_fixture"}]}),
        ]
        observer = console.GoalCorrectionReply()
        seen = [observer.observe(dict(sessionId=native, **row), native, None, {packet: correction})
                for row in rows]
        self.assertEqual(seen[:-1], [None] * 3)
        self.assertEqual(seen[-1], (correction, answer, "Sí, lo estoy laminando. ¿Sigo?"))

    def test_console_retained_terminal_matches_exact_original_and_stop_chain(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        console = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(console)
        with TemporaryDirectory(prefix="claude-console-receipt-") as root:
            path = Path(root) / "native.jsonl"
            native, original, first, answer, summary, terminal = [str(uuid4()) for _ in range(6)]
            rows = [
                dict(type="user", uuid=first, message={"content": f"[Gateway original {original}]\nWork."}),
                dict(type="assistant", uuid=answer, parentUuid=first,
                     message={"content": "Native reply", "stop_reason": "end_turn"}),
                dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=answer,
                     preventedContinuation=False),
                dict(type="system", subtype="turn_duration", uuid=terminal, parentUuid=summary),
            ]

            def write(entries):
                path.write_text("".join(json.dumps(dict(sessionId=native, **row)) + "\n" for row in entries))

            write(rows)
            result = console.retained_terminal_receipt(path, native, original)
            self.assertEqual(result, dict(inputId=original, sessionId=native, rootId=first,
                                          answerId=answer, terminalId=terminal, text="Native reply"))
            with self.assertRaises(ValueError):
                console.retained_terminal_receipt(path, native, str(uuid4()))
            write([*rows[:2], dict(rows[2], preventedContinuation=True), rows[3]])
            with self.assertRaises(ValueError):
                console.retained_terminal_receipt(path, native, original)
            write([*rows[:3], dict(rows[3], parentUuid=str(uuid4()))])
            with self.assertRaises(ValueError):
                console.retained_terminal_receipt(path, native, original)
            write([rows[0], dict(type="user", message={"content": "Different input"}), *rows[1:]])
            with self.assertRaises(ValueError):
                console.retained_terminal_receipt(path, native, original)
            # Claude can record its prompt snapshot between the answer and the Stop summary.
            snapshot = str(uuid4())
            trailing = dict(type="attachment", uuid=snapshot, parentUuid=answer,
                            attachment={"type": "prompt_snapshot", "systemPrompt": ["fixture"]})
            write([*rows[:2], trailing, dict(rows[2], parentUuid=snapshot), rows[3]])
            self.assertEqual(console.retained_terminal_receipt(path, native, original)["terminalId"], terminal)
            # A snapshot that does not follow the answer does not close it.
            write([*rows[:2], dict(trailing, parentUuid=str(uuid4())), dict(rows[2], parentUuid=snapshot), rows[3]])
            with self.assertRaises(ValueError):
                console.retained_terminal_receipt(path, native, original)

    def test_console_finishes_from_native_transcript_without_stop_event(self):
        harness = r"""import importlib.util, json, sys
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
state = Path(sys.argv[2])
native = sys.argv[3]
trailing_snapshot = sys.argv[4] == "snapshot"
transcript = state / "transcript.jsonl"
worker.cmw.workspace_transcript = lambda *_: transcript
worker.cmw.account_verified = lambda *_: True

def paste(packet):
    root, answer, snapshot, summary = [str(uuid4()) for _ in range(4)]
    rows = [
        dict(type="user", uuid=root, message={"content": packet}),
        dict(type="assistant", uuid=answer, parentUuid=root,
             message={"content": "Native answer", "stop_reason": "end_turn"}),
        # Claude 2.1.325 can record its prompt snapshot between the answer and the Stop summary.
        *([dict(type="attachment", uuid=snapshot, parentUuid=answer,
                attachment={"type": "prompt_snapshot", "systemPrompt": ["fixture"]})]
          if trailing_snapshot else []),
        dict(type="system", subtype="stop_hook_summary", uuid=summary,
             parentUuid=snapshot if trailing_snapshot else answer, preventedContinuation=False),
        dict(type="system", subtype="turn_duration", parentUuid=summary),
    ]
    transcript.write_text("".join(json.dumps(dict(sessionId=native, **row)) + "\n" for row in rows))

console = SimpleNamespace(state=state, owned_server=lambda: True,
                          running_session=lambda: native, screen=lambda: "", paste=paste,
                          server_alive=lambda: True, working=lambda: False)
start = worker.cmw.frame(3)
coordinates = {key: start[key] for key in ("schema", "inputId", "sessionId")}
def outcome(value):
    worker.cmw.send(coordinates, "outcome", outcome=value)
worker.run_turn({"workspace": str(state)}, "fixture-scope", "", {}, start, coordinates, outcome,
                console, False, None)
"""
        for shape in ("direct", "snapshot"):
            with self.subTest(shape), TemporaryDirectory(prefix="claude-console-terminal-") as root:
                native = str(uuid4())
                coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                child = subprocess.Popen(
                    ["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE), root, native, shape],
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0,
                )
                with child:
                    try:
                        send(child, dict(**coords, type="start", freshNativeSessionId=native,
                                         text="Fixture original", humanOriginal=True))
                        self.assertEqual(read(child)["type"], "prepare_submission")
                        send(child, dict(**coords, type="submission_decision", committed=True,
                                         observeAcceptance=True))
                        self.assertEqual(read(child)["type"], "input_accepted")
                        result = read(child)["outcome"]
                        self.assertEqual(result, dict(phase="completed", sessionId=native,
                                                      text="Native answer", steerSubmitted=[]))
                        self.assertEqual(child.wait(timeout=4), 0)
                    finally:
                        if child.poll() is None:
                            child.kill()

    def test_steer_decider_cuts_only_effect_free_waits(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        console = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(console)
        cancellable = {
            "sleep 600": "wait",
            "while ! test -f /tmp/ready; do sleep 5; done": "wait",
            "gh run watch 123 --exit-status": "observation",
            "gh pr checks 42 --watch 2>&1 | tail -n 20": "observation",
            "tail -f /var/log/syslog": "observation",
            "timeout 60 journalctl --user -f -u example": "observation",
            "rg -n needle src | head -50": "read",
            "git -C /work log --oneline -5 && git status --short": "read",
            "curl -fsSL https://example.invalid/health >/dev/null": "read",
            "for i in 1 2 3; do ls /tmp; sleep 1; done": "wait",
        }
        for command, label in cancellable.items():
            self.assertEqual(console.decide_tool("Bash", {"command": command}), (True, label), command)
        never = {
            "git push origin HEAD": "may_have_effects",
            "git commit -am fix": "may_have_effects",
            "sleep 5; rm -rf build": "may_have_effects",
            "sleep 5 && echo done > status.txt": "writes_file",
            "cat a >> b": "writes_file",
            "ls | tee listing.txt": "may_have_effects",
            "sed -i s/a/b/ file": "may_have_effects",
            "curl -X POST https://example.invalid/deploy": "may_have_effects",
            "curl -o out.bin https://example.invalid/file": "may_have_effects",
            "timeout 60 curl -X POST https://example.invalid/x": "may_have_effects",
            "gh api -X PATCH repos/o/r -f state=closed": "may_have_effects",
            "gh pr merge 42": "may_have_effects",
            "systemctl --user restart example": "may_have_effects",
            "./deploy.sh": "may_have_effects",
            "cargo test": "may_have_effects",
            "python3 manage.py migrate": "may_have_effects",
            "find . -name '*.tmp' -delete": "may_have_effects",
            "echo $(rm -rf x)": "substitution",
            "sleep 1 && cat <<EOF > f\nx\nEOF": "writes_file",
            "sudo sleep 5": "may_have_effects",
        }
        for command, label in never.items():
            self.assertEqual(console.decide_tool("Bash", {"command": command}), (False, label), command)
        self.assertEqual(console.decide_tool("Bash", {"command": "sleep 60", "run_in_background": True}),
                         (False, "background_launch"))
        for tool in ("Write", "Edit", "NotebookEdit", "REPL", "Agent", "mcp__gateway__interaction_controller"):
            self.assertEqual(console.decide_tool(tool, {"command": "sleep 60"}), (False, "may_have_effects"))
        self.assertEqual(console.decide_tool("Poll", {}), (False, "in_process_tool"))

    def run_aggressive_steer(self, command, *, priority="human", mode="on", voice_mode="off",
                             kind=None, text="Stop waiting; do this instead", stop=False):
        """Drive one console turn whose single Bash tool runs command when a steer arrives."""
        harness = r"""import importlib.util, json, subprocess, sys, time
from pathlib import Path
from types import SimpleNamespace

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
state = Path(sys.argv[2])
native = sys.argv[3]
transcript = state / "transcript.jsonl"
transcript.touch()
worker.cmw.workspace_transcript = lambda *_: transcript
worker.cmw.account_verified = lambda *_: True
fake = subprocess.Popen([sys.executable, "-B", sys.argv[4], str(state), native])
pastes = []

def paste(packet):
    pastes.append(packet)
    name = "original" if len(pastes) == 1 else "steer"
    (state / (name + ".tmp")).write_text(packet)
    (state / (name + ".tmp")).rename(state / name)

console = SimpleNamespace(state=state, owned_server=lambda: True,
                          running_session=lambda: native, screen=lambda: "", paste=paste,
                          server_alive=lambda: True, native_pid=lambda: fake.pid,
                          key=lambda name: (state / "escape").write_text(name), working=lambda: False)
start = worker.cmw.frame(3)
coordinates = {key: start[key] for key in ("schema", "inputId", "sessionId")}
def outcome(value):
    worker.cmw.send(coordinates, "outcome", outcome=value)
try:
    worker.run_turn({"workspace": str(state), "aggressiveSteer": json.loads(sys.argv[5]),
                     "aggressiveSteerVoice": json.loads(sys.argv[6])}, "fixture-scope", "", {}, start,
                    coordinates, outcome, console, False, None)
finally:
    fake.wait(timeout=60)
"""
        native_fixture = r"""import json, os, subprocess, sys, time
from pathlib import Path
from uuid import uuid4

state, native = Path(sys.argv[1]), sys.argv[2]
transcript = state / "transcript.jsonl"
command = (state / "command").read_text()
stamp = lambda: time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime())
parent = None
def row(**fields):
    global parent
    fields.setdefault("uuid", str(uuid4()))
    value = dict(sessionId=native, parentUuid=parent, timestamp=stamp(), **fields)
    parent = fields["uuid"]
    with transcript.open("a") as stream:
        stream.write(json.dumps(value) + "\n")
    return value
def wait_for(name, seconds=30):
    deadline = time.monotonic() + seconds
    while not (state / name).exists():
        if time.monotonic() > deadline:
            raise SystemExit("missing " + name)
        time.sleep(.05)
    return (state / name).read_text()

row(type="user", message={"content": wait_for("original")})
row(type="assistant", message={"content": [{"type": "tool_use", "id": "toolu_fixture", "name": "Bash",
                                            "input": {"command": command}}], "stop_reason": "tool_use"})
quoted = "'" + command.replace("'", "'\"'\"'") + "'"
began = time.monotonic()
shell = subprocess.Popen(["/bin/bash", "-c", "true && eval " + quoted + " < /dev/null && pwd -P >| /dev/null"],
                         cwd=state, start_new_session=True)
(state / "tool-running").write_text(str(shell.pid))
while shell.poll() is None:
    if (state / "escape").exists():
        # Escape: the native turn ends interrupted without a final answer.
        os.killpg(shell.pid, 15)
        code = shell.wait()
        row(type="user", message={"content": [{"type": "tool_result", "tool_use_id": "toolu_fixture",
                                               "is_error": True, "content": "Interrupted by user"}]})
        row(type="user", message={"content": [{"type": "text", "text": "[Request interrupted by user]"}]})
        (state / "tool-exit").write_text(json.dumps({"code": code, "elapsed": time.monotonic() - began,
                                                      "escaped": True}))
        raise SystemExit
    time.sleep(.05)
code = shell.wait()
elapsed = time.monotonic() - began
row(type="user", message={"content": [{"type": "tool_result", "tool_use_id": "toolu_fixture",
                                       "is_error": code != 0, "content": "Exit code %d" % code}]})
# The queued correction joins the same native turn at this tool boundary.
steer = wait_for("steer")
row(type="attachment", attachment={"type": "queued_command", "prompt": steer})
answer = row(type="assistant", requestId="req_fixture_final_answer", message={"content": "tool exit %d after %.1fs; correction applied" % (code, elapsed),
                                        "stop_reason": "end_turn"})
summary = row(type="system", subtype="stop_hook_summary", preventedContinuation=False)
row(type="system", subtype="turn_duration")
(state / "tool-exit").write_text(json.dumps({"code": code, "elapsed": elapsed}))
"""
        with TemporaryDirectory(prefix="claude-console-steer-") as root:
            base = Path(root)
            (base / "command").write_text(command)
            fixture = base / "native-fixture.py"
            fixture.write_text(native_fixture)
            native = str(uuid4())
            coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
            steer = str(uuid4())
            child = subprocess.Popen(
                ["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE), root, native, str(fixture), json.dumps(mode),
                 json.dumps(voice_mode)],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0,
            )
            frames = []
            with child:
                try:
                    send(child, dict(**coords, type="start", freshNativeSessionId=native,
                                     text="Fixture original", humanOriginal=True))
                    prepared = read(child)
                    offered = {mode, voice_mode} - {False, "off"}
                    self.assertIs(prepared.get("steerToolCancel", False), bool(offered))
                    # Gateway echoes the offered modes; an unoffered echo must not enable cuts.
                    send(child, dict(**coords, type="submission_decision", committed=True, steering=True,
                                     targetedInterrupt=True, steerToolCancel=True,
                                     steerModes=prepared.get("steerModes", {"text": "on", "voice": "on"}),
                                     observeAcceptance=True))
                    deadline = time.monotonic() + 20
                    while not (base / "tool-running").exists():
                        self.assertLess(time.monotonic(), deadline)
                        time.sleep(.05)
                    time.sleep(.3)
                    correction = dict(**coords, type="steer", id=steer, text=text)
                    if priority:
                        correction["priority"] = priority
                    if kind:
                        correction["kind"] = kind
                    send(child, correction)
                    while True:
                        frame = read(child)
                        frames.append(frame)
                        if frame["type"] == "steer_stop" and stop:
                            # A correction already in flight can precede the interruption frame.
                            send(child, dict(**coords, type="steer", id=str(uuid4()),
                                             text="Keep for the next turn", priority="human", kind="text"))
                            send(child, dict(**coords, type="interrupt"))
                        if frame["type"] == "outcome":
                            break
                    self.assertEqual(child.wait(timeout=60), 0)
                finally:
                    if child.poll() is None:
                        child.kill()
            exit_ = json.loads((base / "tool-exit").read_text())
            log = base / "steer-decisions.jsonl"
            decisions = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
            for entry in decisions:
                self.assertNotIn(text, json.dumps(entry))
            decisions = [(entry["outcome"] if "outcome" in entry else entry["decision"], entry["reason"])
                         for entry in decisions]
            effect = (base / "effect.txt").read_text() if (base / "effect.txt").exists() else None
            return frames, exit_, decisions, effect, steer, native

    def test_a_human_steer_owes_a_reply_published_beside_its_tool_call_once(self):
        """Nicolás, 2026-12-10: the answer to a mid-turn message is published as
        soon as the message that calls the next tool records it, once, and the
        turn's answer at its end does not repeat it."""
        harness = r"""import importlib.util, json, subprocess, sys
from pathlib import Path
from types import SimpleNamespace

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
state, native = Path(sys.argv[2]), sys.argv[3]
transcript = state / "transcript.jsonl"
transcript.touch()
worker.cmw.workspace_transcript = lambda *_: transcript
worker.cmw.account_verified = lambda *_: True
fake = subprocess.Popen([sys.executable, "-B", sys.argv[4], str(state), native])
pastes = []

def paste(packet):
    pastes.append(packet)
    name = "original" if len(pastes) == 1 else "steer"
    (state / (name + ".tmp")).write_text(packet)
    (state / (name + ".tmp")).rename(state / name)

console = SimpleNamespace(state=state, owned_server=lambda: True, running_session=lambda: native,
                          screen=lambda: "", paste=paste, server_alive=lambda: True,
                          native_pid=lambda: fake.pid, key=lambda name: None, working=lambda: False)
start = worker.cmw.frame(3)
coordinates = {key: start[key] for key in ("schema", "inputId", "sessionId")}
try:
    worker.run_turn({"workspace": str(state)}, "fixture-scope", "", {}, start, coordinates,
                    lambda value: worker.cmw.send(coordinates, "outcome", outcome=value),
                    console, False, None)
finally:
    fake.wait(timeout=60)
"""
        native_fixture = r"""import json, sys, time
from pathlib import Path
from uuid import uuid4

state, native = Path(sys.argv[1]), sys.argv[2]
transcript = state / "transcript.jsonl"
parent = None
def row(**fields):
    global parent
    fields.setdefault("uuid", str(uuid4()))
    value = dict(sessionId=native, parentUuid=parent, **fields)
    parent = fields["uuid"]
    with transcript.open("a") as stream:
        stream.write(json.dumps(value) + "\n")
    return value
def wait_for(name, seconds=30):
    deadline = time.monotonic() + seconds
    while not (state / name).exists():
        if time.monotonic() > deadline:
            raise SystemExit("missing " + name)
        time.sleep(.05)
    return (state / name).read_text()

row(type="user", message={"content": wait_for("original")})
row(type="assistant", requestId="req_1", message={"content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash",
                                                              "input": {}}], "stop_reason": "tool_use"})
(state / "tool-running").touch()
steer = wait_for("steer")
sid = steer.split("]", 1)[0].rsplit(" ", 1)[1]
row(type="user", message={"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "ok"}]})
row(type="attachment", attachment={"type": "queued_command", "prompt": steer})
(state / "owed-at-steer").write_text((state / "steers-owed.json").read_text())
reply = "[Gateway reply %s]\nVa bien, sigo con el PR.\n[Gateway end reply %s]\nNow the tests." % (sid, sid)
row(type="assistant", requestId="req_2", message={"content": [{"type": "text", "text": reply}],
                                                  "stop_reason": "tool_use"})
row(type="assistant", requestId="req_2", message={"content": [{"type": "tool_use", "id": "toolu_2", "name": "Bash",
                                                              "input": {}}], "stop_reason": "tool_use"})
# The tool result waits for the published reply: nothing here depends on it.
wait_for("release")
(state / "owed-after-reply").write_text(str((state / "steers-owed.json").exists()))
row(type="user", message={"content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": "ok"}]})
row(type="assistant", requestId="req_3", message={"content": [{"type": "text", "text": "Done: PR open."}],
                                                  "stop_reason": "end_turn"})
row(type="system", subtype="stop_hook_summary", preventedContinuation=False)
row(type="system", subtype="turn_duration")
"""
        with TemporaryDirectory(prefix="claude-console-owed-") as root:
            base = Path(root)
            fixture = base / "native-fixture.py"
            fixture.write_text(native_fixture)
            native = str(uuid4())
            coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
            steer = str(uuid4())
            child = subprocess.Popen(["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE), root, native,
                                      str(fixture)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
            frames = []
            with child:
                try:
                    send(child, dict(**coords, type="start", freshNativeSessionId=native,
                                     text="Fixture original", humanOriginal=True))
                    read(child)
                    send(child, dict(**coords, type="submission_decision", committed=True, steering=True,
                                     liveCorrectionReplies=True, observeAcceptance=True))
                    deadline = time.monotonic() + 20
                    while not (base / "tool-running").exists():
                        self.assertLess(time.monotonic(), deadline)
                        time.sleep(.05)
                    send(child, dict(**coords, type="steer", id=steer, text="¿Cómo va?", priority="human"))
                    while True:
                        frame = read(child)
                        frames.append(frame)
                        if frame["type"] == "steer_reply":
                            (base / "release").touch()
                        if frame["type"] == "outcome":
                            break
                    self.assertEqual(child.wait(timeout=60), 0)
                finally:
                    if child.poll() is None:
                        child.kill()
            owed = json.loads((base / "owed-at-steer").read_text())
            self.assertEqual([item["id"] for item in owed["steers"]], [steer])
            self.assertEqual((base / "owed-after-reply").read_text(), "False")
            self.assertFalse((base / "steers-owed.json").exists())
        replies = [frame for frame in frames if frame["type"] == "steer_reply"]
        self.assertEqual([(frame["id"], frame["text"]) for frame in replies], [(steer, "Va bien, sigo con el PR.")])
        outcome = frames[-1]["outcome"]
        self.assertEqual(outcome["phase"], "completed")
        self.assertEqual(outcome["text"], "Done: PR open.")
        self.assertNotIn("Gateway reply", json.dumps(frames))

    def test_human_steer_cuts_a_cancellable_wait_and_continues_the_same_turn(self):
        frames, exit_, decisions, _, steer, native = self.run_aggressive_steer("sleep 45")
        kinds = [frame["type"] for frame in frames]
        self.assertEqual(kinds.count("steer_tool_decision"), 1, kinds)
        decision = next(frame for frame in frames if frame["type"] == "steer_tool_decision")
        self.assertEqual({key: decision[key] for key in ("toolUseId", "tool", "decision", "reason")},
                         dict(toolUseId="toolu_fixture", tool="Bash", decision="cancelled", reason="wait"))
        self.assertEqual(len(decision), 8)
        self.assertNotIn("sleep", json.dumps(decision))
        self.assertNotEqual(exit_["code"], 0)
        self.assertLess(exit_["elapsed"], 20)
        self.assertIn(dict(type="steer_accepted", ids=[steer]),
                      [{k: v for k, v in frame.items() if k in ("type", "ids")} for frame in frames])
        self.assertLess(kinds.index("steer_tool_decision"), kinds.index("steer_accepted"))
        result = frames[-1]["outcome"]
        self.assertEqual(result["phase"], "completed")
        self.assertEqual(result["sessionId"], native)
        self.assertIn("correction applied", result["text"])
        self.assertEqual(decisions,
                         [("normal", "no_signal"), ("cancelled", "wait")])

    def test_human_steer_never_interrupts_a_write(self):
        frames, exit_, decisions, effect, steer, _ = self.run_aggressive_steer(
            "sleep 3 && echo written > effect.txt")
        self.assertEqual(exit_["code"], 0)
        self.assertGreaterEqual(exit_["elapsed"], 2.5)
        self.assertEqual(effect, "written\n")
        decision = [frame for frame in frames if frame["type"] == "steer_tool_decision"]
        self.assertEqual([(frame["decision"], frame["reason"]) for frame in decision],
                         [("deferred", "writes_file")])
        self.assertEqual(decisions,
                         [("normal", "no_signal"), ("deferred", "writes_file")])
        self.assertIn(steer, [frame.get("ids", [None])[0] for frame in frames if frame["type"] == "steer_accepted"])
        self.assertEqual(frames[-1]["outcome"]["phase"], "completed")

    def test_auto_mode_cuts_only_for_an_urgent_human_message(self):
        frames, exit_, decisions, _, _, _ = self.run_aggressive_steer(
            "sleep 45", mode="auto", text="PARÁ, eso no!!")
        self.assertNotEqual(exit_["code"], 0)
        self.assertLess(exit_["elapsed"], 20)
        self.assertEqual(decisions,
                         [("urgent", "exclamation"), ("cancelled", "wait")])
        self.assertEqual(frames[-1]["outcome"]["phase"], "completed")
        frames, exit_, decisions, _, steer, _ = self.run_aggressive_steer(
            "sleep 3", mode="auto", text="cuando termines, revisá también el README")
        self.assertEqual(exit_["code"], 0)
        self.assertGreaterEqual(exit_["elapsed"], 2.5)
        self.assertEqual(decisions,
                         [("normal", "no_signal")])
        self.assertFalse([frame for frame in frames if frame["type"] == "steer_tool_decision"])
        self.assertIn(steer, [frame.get("ids", [None])[0] for frame in frames if frame["type"] == "steer_accepted"])

    def test_auto_mode_never_cuts_a_write_however_urgent(self):
        frames, exit_, decisions, effect, _, _ = self.run_aggressive_steer(
            "sleep 3 && echo written > effect.txt", mode="auto", text="STOP!! URGENTE")
        self.assertEqual(exit_["code"], 0)
        self.assertEqual(effect, "written\n")
        self.assertEqual(decisions,
                         [("urgent", "exclamation"), ("deferred", "writes_file")])

    def test_off_mode_never_cuts_even_if_gateway_offers(self):
        for mode in ("off", False):
            frames, exit_, decisions, _, _, _ = self.run_aggressive_steer("sleep 3", mode=mode, text="stop!!")
            self.assertEqual(exit_["code"], 0)
            self.assertGreaterEqual(exit_["elapsed"], 2.5)
            self.assertEqual(decisions, [])
            self.assertFalse([frame for frame in frames if frame["type"] == "steer_tool_decision"])

    def test_steer_modes_per_input_kind(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        console = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(console)
        for text, voice, expected in (
                (True, True, {"text": "on", "voice": "reactive"}),
                ("auto", "reactive", {"text": "auto", "voice": "reactive"}),
                ("on", "auto", {"text": "on", "voice": "auto"}),
                (False, None, {"text": "off", "voice": "off"}),
                (None, "on", {"text": "off", "voice": "on"}),
                ("reactive", "loud", {"text": "off", "voice": "off"})):
            profile = {key: value for key, value in (("aggressiveSteer", text), ("aggressiveSteerVoice", voice))
                       if value is not None}
            self.assertEqual(console.steer_modes(profile), expected, profile)

    def test_reactive_voice_stop_interrupts_and_leaves_the_message_for_the_next_turn(self):
        frames, exit_, decisions, _, steer, native = self.run_aggressive_steer(
            "sleep 45", mode="auto", voice_mode="reactive", kind="voice", text="para, para", stop=True)
        stops = [frame for frame in frames if frame["type"] == "steer_stop"]
        self.assertEqual([(frame["id"], frame["reason"], len(frame)) for frame in stops],
                         [(steer, "repeated_token", 6)])
        self.assertTrue(exit_["escaped"])
        self.assertLess(exit_["elapsed"], 20)
        self.assertFalse([frame for frame in frames if frame["type"] in ("steer_accepted", "steer_tool_decision")])
        self.assertEqual(frames[-1]["outcome"],
                         dict(phase="interrupted", sessionId=native, cancelled=[], steerSubmitted=[]))
        self.assertEqual(decisions, [("stop", "repeated_token")])

    def test_voice_mode_applies_only_to_voice_input(self):
        # Text "off" with voice "reactive": a typed message is a plain steer.
        frames, exit_, decisions, _, steer, _ = self.run_aggressive_steer(
            "sleep 3", mode="off", voice_mode="reactive", kind="text", text="para, para")
        self.assertEqual(exit_["code"], 0)
        self.assertEqual(decisions, [])
        self.assertEqual(frames[-1]["outcome"]["steerSubmitted"], [steer])
        # Voice "reactive": every voice correction is a safe early steer.
        frames, exit_, decisions, _, _, _ = self.run_aggressive_steer(
            "sleep 45", mode="off", voice_mode="reactive", kind="voice", text="mirá el otro archivo")
        self.assertNotEqual(exit_["code"], 0)
        self.assertEqual(decisions, [("normal", "no_signal"), ("cancelled", "wait")])

    def test_attributed_steer_waits_for_the_next_tool_boundary(self):
        frames, exit_, decisions, _, steer, _ = self.run_aggressive_steer("sleep 3", priority=None)
        self.assertEqual(exit_["code"], 0)
        self.assertGreaterEqual(exit_["elapsed"], 2.5)
        self.assertFalse([frame for frame in frames if frame["type"] == "steer_tool_decision"])
        self.assertEqual(decisions, [])
        self.assertEqual(frames[-1]["outcome"]["phase"], "completed")

    def test_acknowledgement_requires_exact_permission_and_work_resumes(self):
        with TemporaryDirectory(prefix="code-mode-handoff-fixture-") as root:
            base = Path(root)
            shim = base / "fake-claude"
            shim.write_text("#!/usr/bin/python3\n" + FIXTURE)
            shim.chmod(0o700)
            body = {"beingRef": "fixture", "embodimentId": "fixture-body",
                    "incarnationId": "fixture-incarnation", "manifestHash": "0" * 64}
            profile = base / "profile.json"
            profile.write_text(json.dumps({"binary": str(shim), "home": root, "workspace": root,
                "topicId": "17", "model": "fixture", "subscriptionEmail": "fixture@example.invalid", "body": body}))
            profile.chmod(0o600)

            def invoke(resume=None, *, acknowledgement=False, attestation=False):
                with subprocess.Popen(["/usr/bin/python3", "-B", str(WORKER), "--profile", str(profile),
                                       "--topic-models-v1", "--session-selection-v1"],
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0) as child:
                    coordinates = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                    packet = dict(**coordinates, type="start", freshNativeSessionId=str(uuid4()),
                                  text="Fixture only", humanOriginal=False, routedHuman=True,
                                  routedHostAccess=True, body=body, workspace=root, topicId="17", resume=resume)
                    if acknowledgement:
                        packet["handoffAcknowledgement"] = True
                    send(child, packet)
                    prepared = read(child)
                    self.assertEqual(prepared["type"], "prepare_submission")
                    self.assertIs(prepared.get("handoffAcknowledgement", False), acknowledgement)
                    decision = dict(**coordinates, type="submission_decision", committed=True)
                    if attestation:
                        decision["handoffAcknowledgement"] = True
                    send(child, decision)
                    result = read(child)["outcome"]
                    self.assertEqual(child.wait(timeout=4), 0)
                    return prepared, result

            _, refused = invoke(acknowledgement=True)
            self.assertEqual(refused["phase"], "not_submitted")
            self.assertFalse((base / ".claude" / "projects").exists())
            prepared, acknowledged = invoke(acknowledgement=True, attestation=True)
            self.assertEqual(acknowledged["handoffAcknowledgement"], {"question": None})
            self.assertEqual(acknowledged["tokens"], {"input_tokens": 2, "output_tokens": 3})
            native = prepared["nativeSessionId"]
            self.assertEqual(acknowledged["sessionId"], native)
            _, finished = invoke(resume={"sessionId": native, "scope": prepared["sessionScope"]})
            self.assertEqual(finished["sessionId"], native)
            self.assertEqual(finished["text"], "Receipt verified")

    def test_console_acknowledges_only_without_a_resident_writer(self):
        with TemporaryDirectory(prefix="claude-console-handoff-") as root:
            base = Path(root)
            shim = base / "fake-claude"
            shim.write_text("#!/usr/bin/python3\n" + FIXTURE)
            shim.chmod(0o700)
            body = {"beingRef": "fixture", "embodimentId": "fixture-body",
                    "incarnationId": "fixture-incarnation", "manifestHash": "0" * 64}
            profile = base / "profile.json"
            profile.write_text(json.dumps({"binary": str(shim), "home": root, "workspace": root,
                "topicId": "17", "model": "fixture", "subscriptionEmail": "fixture@example.invalid", "body": body}))
            profile.chmod(0o600)
            harness = r"""import importlib.util, sys
from pathlib import Path
from types import SimpleNamespace
spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
worker.STATE_ROOT = Path(sys.argv[2])
status = sys.argv[4]
worker.Console.unit_status = lambda self: SimpleNamespace(
    stdout=status + "\n", returncode={"inactive": 4, "active": 0, "unknown": 1}[status])
worker.Console.server_alive = lambda self: status == "active"
# systemd and the process table agree with the unit status.
worker.unit_ended = lambda name: status == "inactive"
worker.native_processes = lambda native: status == "active"
worker.main(sys.argv[3])
"""
            native = str(uuid4())
            state = base / "17"
            state.mkdir()
            project = re.sub(r"[^A-Za-z0-9-]", "-", str(base))
            transcript = base / ".claude" / "projects" / project / (native + ".jsonl")

            def invoke(status, resume=None, permit=True):
                with subprocess.Popen(["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE),
                                       root, str(profile), status], stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, bufsize=0) as child:
                    coordinates = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                    packet = dict(**coordinates, type="start", freshNativeSessionId=native,
                                  text="Fixture only", humanOriginal=False, routedHuman=True,
                                  routedHostAccess=True, body=body, workspace=root, topicId="17",
                                  resume=resume, handoffAcknowledgement=True)
                    send(child, packet)
                    result = read(child)
                    if result["type"] == "prepare_submission":
                        selected = result
                        self.assertIs(selected["handoffAcknowledgement"], True)
                        self.assertEqual(selected["nativeSessionId"], native)
                        send(child, dict(**coordinates, type="submission_decision", committed=True,
                                         handoffAcknowledgement=permit))
                        result = read(child)
                    else:
                        selected = None
                    self.assertEqual(child.wait(timeout=4), 0)
                    return selected, result["outcome"]

            for status in ("active", "unknown"):
                selected, refused = invoke(status)
                self.assertIsNone(selected)
                self.assertEqual(refused["phase"], "not_submitted")
            with (state / "writer.lock").open("a") as lease:
                fcntl.flock(lease, fcntl.LOCK_EX)
                selected, refused = invoke("inactive")
                self.assertIsNone(selected)
                self.assertEqual(refused["reason"], "console_writer_busy")
            (state / "turn-active").write_text("unresolved prior writer")
            selected, refused = invoke("inactive")
            self.assertIsNone(selected)
            self.assertEqual(refused["reason"], "console_acknowledgement_resident_writer_present")
            (state / "turn-active").unlink()
            _, refused = invoke("inactive", permit=False)
            self.assertEqual(refused["phase"], "not_submitted")
            self.assertFalse(transcript.is_file())

            prepared, outcome = invoke("inactive")
            self.assertEqual(outcome["sessionId"], native)
            self.assertEqual(outcome["handoffAcknowledgement"], {"question": None})
            self.assertTrue(transcript.is_file())
            before = transcript.read_bytes()
            pin = {"sessionId": native, "scope": prepared["sessionScope"]}
            _, refused = invoke("active", resume=pin)
            self.assertEqual(refused["phase"], "not_submitted")
            self.assertEqual(transcript.read_bytes(), before)
            continued, outcome = invoke("inactive", resume=pin)
            self.assertEqual(continued["sessionScope"], pin["scope"])
            self.assertEqual(outcome["sessionId"], native)
            self.assertEqual(len(transcript.read_bytes().splitlines()), 2)

    def test_exact_fresh_resume_and_refusal(self):
        with TemporaryDirectory(prefix="code-mode-pty-fixture-") as root:
            base = Path(root)
            shim = base / "fake-claude"
            shim.write_text("#!/usr/bin/python3\n" + FIXTURE)
            shim.chmod(0o700)
            body = {"beingRef": "fixture", "embodimentId": "fixture-body",
                    "incarnationId": "fixture-incarnation", "manifestHash": "0" * 64}
            profile = base / "profile.json"
            profile.write_text(json.dumps({"binary": str(shim), "home": root, "workspace": root,
                "topicId": "17", "model": "fixture", "subscriptionEmail": "fixture@example.invalid", "body": body}))
            profile.chmod(0o600)
            checked = subprocess.run(["/usr/bin/python3", "-B", str(WORKER), "--check-profile", str(profile)],
                                     timeout=8)
            self.assertEqual(checked.returncode, 0)
            prior = None
            native = None
            for allowed in (True, False, True):
                with subprocess.Popen(["/usr/bin/python3", "-B", str(WORKER), "--profile", str(profile)],
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0) as child:
                    coordinates = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                    send(child, dict(**coordinates, type="start", freshNativeSessionId=str(uuid4()),
                                     text="Fixture only\nSecond line", humanOriginal=True,
                                     body=body, workspace=root, topicId="17", resume=prior,
                                     controller=True, standingIdentity="fixture-standing-identity",
                                     sessionInstructions="fixture-startup-context",
                                     attachments=[{"name": "fixture-file", "mime": "text/plain",
                                                   "path": str(base / "fixture.txt")}]))
                    prepare = read(child)
                    self.assertEqual(prepare["type"], "prepare_submission")
                    self.assertIs(prepare["workAcceptance"], True)
                    native = native or prepare["nativeSessionId"]
                    self.assertEqual(prepare["nativeSessionId"], native)
                    send(child, dict(**coordinates, type="submission_decision", committed=allowed,
                                     observeAcceptance=True, requireWork=True))
                    if allowed:
                        self.assertEqual(read(child), dict(**coordinates, type="controller_call",
                            nativeSessionId=native, callId=1, operation="capabilities", arguments={}))
                        send(child, dict(**coordinates, type="controller_reply", callId=1, success=True,
                                         text="Receipt verified"))
                        self.assertEqual(read(child), dict(**coordinates, type="input_accepted",
                                                          nativeSessionId=native))
                    outcome = read(child)["outcome"]
                    self.assertEqual(outcome["phase"], "completed" if allowed else "not_submitted")
                    if allowed:
                        self.assertEqual(outcome["text"], "Receipt verified")
                        self.assertEqual(outcome["providerRequests"], 1)
                        self.assertEqual(outcome["tokens"]["output_tokens"], 4)
                    self.assertEqual(child.wait(timeout=4), 0)
                    prior = {"sessionId": native, "scope": prepare["sessionScope"]}

            with subprocess.Popen(["/usr/bin/python3", "-B", str(WORKER), "--profile", str(profile)],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0) as child:
                coordinates = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                send(child, dict(**coordinates, type="start", freshNativeSessionId=str(uuid4()),
                                 text="interrupt-before-result", humanOriginal=True,
                                 body=body, workspace=root, topicId="17", resume=prior))
                self.assertTrue(read(child)["targetedInterrupt"])
                send(child, dict(**coordinates, type="submission_decision", committed=True,
                                 targetedInterrupt=True))
                for _ in range(80):
                    if (base / "synthetic-submitted").exists():
                        break
                    time.sleep(.05)
                self.assertTrue((base / "synthetic-submitted").exists())
                send(child, dict(**coordinates, type="interrupt"))
                self.assertEqual(read(child)["outcome"],
                                 {"phase": "interrupted", "sessionId": native, "cancelled": []})
                self.assertTrue((base / "synthetic-interrupt").exists())
                self.assertEqual(child.wait(timeout=4), 0)

    def test_relocation_moves_the_same_transcript_idempotently(self):
        spec = importlib.util.spec_from_file_location("code_mode_worker", WORKER)
        cmw = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(cmw)
        with TemporaryDirectory(prefix="claude-relocation-") as config:
            native = str(uuid4())
            guarded = []
            guard = lambda: guarded.append(1)
            old = cmw.workspace_transcript(config, "/topics/shared", native)
            new = cmw.workspace_transcript(config, "/topics/Design--1-2/project", native)
            self.assertEqual(cmw.relocate_transcript(config, "/topics/shared", "/topics/Design--1-2/project", native, guard=guard),
                             "missing")
            (old.parent / native / "subagents").mkdir(parents=True)
            old.write_text("prior\n")
            inode = old.stat().st_ino
            self.assertEqual(cmw.relocate_transcript(config, "/topics/shared", "/topics/Design--1-2/project", native, guard=guard),
                             "relocated")
            self.assertEqual((new.stat().st_ino, new.read_text()), (inode, "prior\n"))
            self.assertTrue((new.parent / native / "subagents").is_dir())
            self.assertFalse(old.exists() or (old.parent / native).exists())
            self.assertEqual(cmw.relocate_transcript(config, "/topics/shared", "/topics/Design--1-2/project", native, guard=guard),
                             "already")
            os.link(new, old)
            self.assertEqual(cmw.relocate_transcript(config, "/topics/shared", "/topics/Design--1-2/project", native, guard=guard),
                             "relocated")
            self.assertFalse(old.exists())
            old.write_text("different\n")
            with self.assertRaises(cmw.RelocationConflict):
                cmw.relocate_transcript(config, "/topics/shared", "/topics/Design--1-2/project", native, guard=guard)
            self.assertEqual((old.read_text(), new.read_text()), ("different\n", "prior\n"))
            # Only the two effective moves asked the guard; missing, already
            # and a conflict never do.
            self.assertEqual(len(guarded), 2)
            start = {"workspace": "/topics/new", "relocation": {"sessionId": native, "from": "/topics/old"}}
            self.assertEqual(cmw.selected_relocation(start, "/topics/new"), start["relocation"])
            self.assertIsNone(cmw.selected_relocation({"workspace": "/topics/new"}, "/topics/new"))
            for bad in ({"sessionId": native, "from": "relative"}, {"sessionId": "x", "from": "/a"},
                        {"sessionId": native, "from": "/topics/new"}, {"sessionId": native, "from": "/a", "extra": 1}):
                with self.assertRaises(ValueError):
                    cmw.selected_relocation({"workspace": "/topics/new", "relocation": bad}, "/topics/new")
            with self.assertRaises(ValueError):
                cmw.selected_relocation({"workspace": "/topics/other", "relocation": start["relocation"]}, "/topics/new")

    def test_code_mode_resumes_the_same_session_from_a_migrated_workspace(self):
        with TemporaryDirectory(prefix="code-mode-relocation-") as root:
            base = Path(root)
            shim = base / "fake-claude"
            shim.write_text("#!/usr/bin/python3\n" + FIXTURE)
            shim.chmod(0o700)
            old, new = base / "shared checkout", base / "Design--1-17"
            old.mkdir()
            new.mkdir()
            body = {"beingRef": "fixture", "embodimentId": "fixture-body",
                    "incarnationId": "fixture-incarnation", "manifestHash": "0" * 64}
            profile = base / "profile.json"

            def select(workspace):
                profile.write_text(json.dumps({"binary": str(shim), "home": root, "workspace": str(workspace),
                    "topicId": "17", "model": "fixture", "subscriptionEmail": "fixture@example.invalid",
                    "body": body}))
                profile.chmod(0o600)

            def transcript(workspace, native):
                return base / ".claude" / "projects" / re.sub(r"[^A-Za-z0-9-]", "-", str(workspace)) / (native + ".jsonl")

            def invoke(workspace, resume=None, *, acknowledgement=False, relocation=None):
                with subprocess.Popen(["/usr/bin/python3", "-B", str(WORKER), "--profile", str(profile),
                                       "--topic-models-v1", "--session-selection-v1"],
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0) as child:
                    coordinates = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                    packet = dict(**coordinates, type="start", freshNativeSessionId=str(uuid4()),
                                  text="Fixture only", humanOriginal=False, routedHuman=True,
                                  routedHostAccess=True, body=body, workspace=str(workspace), topicId="17",
                                  resume=resume)
                    if acknowledgement:
                        packet["handoffAcknowledgement"] = True
                    if relocation:
                        packet["relocation"] = relocation
                    send(child, packet)
                    prepared = read(child)
                    if prepared["type"] == "outcome":
                        self.assertEqual(child.wait(timeout=4), 0)
                        return None, prepared["outcome"]
                    send(child, dict(**coordinates, type="submission_decision", committed=True,
                                     **({"handoffAcknowledgement": True} if acknowledgement else {})))
                    result = read(child)["outcome"]
                    self.assertEqual(child.wait(timeout=4), 0)
                    return prepared, result

            select(old)
            prepared, first = invoke(old, acknowledgement=True)
            native = prepared["nativeSessionId"]
            self.assertEqual(first["sessionId"], native)
            history = transcript(old, native).read_bytes()
            pin = {"sessionId": native, "scope": prepared["sessionScope"]}

            # Gateway committed the migration and the owner selected the new profile.
            select(new)
            _, refused = invoke(new, pin)
            self.assertEqual(refused["reason"], "code_mode_resume_scope_unavailable")
            relocation = {"sessionId": native, "from": str(old)}
            _, refused = invoke(new, pin, relocation={"sessionId": native, "from": str(new)})
            self.assertEqual(refused["reason"], "code_mode_relocation_not_supported")
            self.assertEqual(transcript(old, native).read_bytes(), history)
            continued, finished = invoke(new, pin, relocation=relocation)
            self.assertEqual(continued["nativeSessionId"], native)
            self.assertNotEqual(continued["sessionScope"], pin["scope"])
            self.assertEqual(continued["workspace"], str(new))
            self.assertEqual(finished["sessionId"], native)
            self.assertEqual(finished["text"], "Receipt verified")
            self.assertFalse(transcript(old, native).exists())
            moved = transcript(new, native).read_bytes()
            self.assertTrue(moved.startswith(history) and len(moved) > len(history))
            # A retry after the relocation is idempotent and keeps the same session.
            pin = {"sessionId": native, "scope": continued["sessionScope"]}
            again, finished = invoke(new, pin, relocation=relocation)
            self.assertEqual((again["nativeSessionId"], finished["sessionId"]), (native, native))

    def test_console_relocates_only_without_a_previous_directory_writer(self):
        with TemporaryDirectory(prefix="claude-console-relocation-") as root:
            base = Path(root)
            shim = base / "fake-claude"
            shim.write_text("#!/usr/bin/python3\n" + FIXTURE)
            shim.chmod(0o700)
            old, new = base / "shared checkout", base / "Design--1-17"
            old.mkdir()
            new.mkdir()
            body = {"beingRef": "fixture", "embodimentId": "fixture-body",
                    "incarnationId": "fixture-incarnation", "manifestHash": "0" * 64}
            profile = base / "profile.json"

            def select(workspace):
                profile.write_text(json.dumps({"binary": str(shim), "home": root, "workspace": str(workspace),
                    "topicId": "17", "model": "fixture", "subscriptionEmail": "fixture@example.invalid",
                    "body": body}))
                profile.chmod(0o600)

            harness = r"""import importlib.util, sys
from pathlib import Path
from types import SimpleNamespace
spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
worker.STATE_ROOT = Path(sys.argv[2])
status = sys.argv[4]
worker.Console.unit_status = lambda self: SimpleNamespace(
    stdout=status + "\n", returncode={"inactive": 4, "active": 0}[status])
worker.Console.server_alive = lambda self: status == "active"
# systemd and the process table agree with the unit status.
worker.unit_ended = lambda name: status == "inactive"
worker.native_processes = lambda native: status == "active"
worker.main(sys.argv[3])
"""
            state = base / "17"
            state.mkdir()

            def transcript(workspace, native):
                return base / ".claude" / "projects" / re.sub(r"[^A-Za-z0-9-]", "-", str(workspace)) / (native + ".jsonl")

            def invoke(workspace, status="inactive", resume=None, relocation=None):
                with subprocess.Popen(["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE),
                                       root, str(profile), status], stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, bufsize=0) as child:
                    coordinates = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                    packet = dict(**coordinates, type="start", freshNativeSessionId=str(uuid4()),
                                  text="Fixture only", humanOriginal=False, routedHuman=True,
                                  routedHostAccess=True, body=body, workspace=str(workspace), topicId="17",
                                  resume=resume, handoffAcknowledgement=True)
                    if relocation:
                        packet["relocation"] = relocation
                    send(child, packet)
                    result = read(child)
                    selected = None
                    if result["type"] == "prepare_submission":
                        selected = result
                        send(child, dict(**coordinates, type="submission_decision", committed=True,
                                         handoffAcknowledgement=True))
                        result = read(child)
                    self.assertEqual(child.wait(timeout=4), 0)
                    return selected, result["outcome"]

            select(old)
            prepared, outcome = invoke(old)
            native = prepared["nativeSessionId"]
            self.assertEqual(outcome["sessionId"], native)
            history = transcript(old, native).read_bytes()
            pin = {"sessionId": native, "scope": prepared["sessionScope"]}
            relocation = {"sessionId": native, "from": str(old)}

            select(new)
            # Without the relocation the new directory has no transcript to resume.
            selected, refused = invoke(new, resume=pin)
            self.assertIsNone(selected)
            self.assertEqual(refused["reason"], "claude_resume_session_missing")
            # A console still running from the previous directory keeps the transcript.
            selected, refused = invoke(new, "active", resume=pin, relocation=relocation)
            self.assertIsNone(selected)
            self.assertEqual(refused["reason"], "console_acknowledgement_resident_writer_present")
            self.assertEqual(transcript(old, native).read_bytes(), history)

            # The fixture CLI asserts that --resume finds the transcript under the new cwd.
            continued, outcome = invoke(new, resume=pin, relocation=relocation)
            self.assertEqual(continued["nativeSessionId"], native)
            self.assertEqual(continued["sessionScope"], pin["scope"])
            self.assertEqual(outcome["sessionId"], native)
            self.assertFalse(transcript(old, native).exists())
            moved = transcript(new, native).read_bytes()
            self.assertTrue(moved.startswith(history))
            self.assertEqual(len(moved.splitlines()), 2)

    def test_console_restarts_a_resident_writer_from_the_previous_directory(self):
        harness = r"""import importlib.util, json, sys
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
state, config, old, new = map(Path, sys.argv[2:6])
native = sys.argv[6]
worker.cmw.account_verified = lambda *_: True
worker.trust_workspace = lambda *_: None
events = []
worker.launch_command = lambda profile, native, resume, *_: events.append(["launch", native, resume]) or ["claude"]
(state / "workspace").write_text(str(old))
transcript = worker.cmw.workspace_transcript(config, str(new), native)

def paste(packet):
    root, answer, summary = [str(uuid4()) for _ in range(3)]
    rows = [
        dict(type="user", uuid=root, message={"content": packet}),
        dict(type="assistant", uuid=answer, parentUuid=root,
             message={"content": "Native answer", "stop_reason": "end_turn"}),
        dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=answer,
             preventedContinuation=False),
        dict(type="system", subtype="turn_duration", parentUuid=summary),
    ]
    with transcript.open("a") as out:
        out.write("".join(json.dumps(dict(sessionId=native, **row)) + "\n" for row in rows))

running = {"alive": True}
def stop():
    events.append(["stop", (state / "workspace").read_text()])
    running["alive"] = False
def start(command, workspace, env):
    events.append(["start", workspace, worker.cmw.workspace_transcript(config, str(old), native).exists()])
    running["alive"] = True
worker.unit_ended = lambda name: not running["alive"]
worker.native_processes = lambda native: running["alive"]
console = SimpleNamespace(state=state, owned_server=lambda: True, name="fixture-console-unit",
                          server_pid=lambda: 4242 if running["alive"] else None,
                          running_session=lambda: native, screen=lambda: "header\n" + "\u2500" * 20 + "\n\u276f \n" + "\u2500" * 20 + "\nfooter", paste=paste,
                          server_alive=lambda: running["alive"], working=lambda: False, stop=stop,
                          start=start, ready=lambda **_: True,
                          session_file=lambda: state / "native-session")
start_frame = worker.cmw.frame(3)
coordinates = {key: start_frame[key] for key in ("schema", "inputId", "sessionId")}
def outcome(value):
    worker.cmw.send(coordinates, "outcome", outcome=value)
worker.run_turn({"workspace": str(new)}, "fixture-scope", str(config), {}, start_frame, coordinates,
                outcome, console, False, None)
(state / "events.json").write_text(json.dumps(events))
"""
        with TemporaryDirectory(prefix="claude-console-restart-") as root:
            base = Path(root)
            state, config, old, new = base / "state", base / "config", base / "old", base / "new"
            for path in (state, config, old, new):
                path.mkdir()
            native = str(uuid4())
            project = config / "projects" / re.sub(r"[^A-Za-z0-9-]", "-", str(old))
            project.mkdir(parents=True)
            (project / (native + ".jsonl")).write_text(json.dumps({"sessionId": native, "type": "user"}) + "\n")
            coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
            child = subprocess.Popen(
                ["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE), str(state), str(config), str(old),
                 str(new), native],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0,
            )
            with child:
                try:
                    send(child, dict(**coords, type="start", freshNativeSessionId=str(uuid4()),
                                     text="Fixture original", humanOriginal=True, workspace=str(new),
                                     resume={"sessionId": native, "scope": "a" * 64},
                                     relocation={"sessionId": native, "from": str(old)}))
                    prepared = read(child)
                    self.assertEqual(prepared["nativeSessionId"], native)
                    self.assertEqual(prepared["workspace"], str(new))
                    send(child, dict(**coords, type="submission_decision", committed=True))
                    self.assertEqual(read(child)["outcome"],
                                     dict(phase="completed", sessionId=native, text="Native answer", steerSubmitted=[]))
                    self.assertEqual(child.wait(timeout=4), 0)
                finally:
                    if child.poll() is None:
                        child.kill()
            events = json.loads((state / "events.json").read_text())
            # The previous-directory console stops before the move; the new one resumes it.
            self.assertEqual(events, [["stop", str(old)], ["launch", native, True], ["start", str(new), False]])
            self.assertEqual((state / "workspace").read_text(), str(new))
            self.assertFalse((project / (native + ".jsonl")).exists())

    def test_no_relocation_turn_moves_history_while_a_writer_may_live(self):
        # Review round 5: tmux unreachable with the unit active and a live
        # process, and a console that survives its stop. Nothing moves; the
        # original is held with its reason and checked again at its next
        # delivery (where test_console_restarts_... moves it).
        harness = r"""import importlib.util, json, sys
from pathlib import Path
from types import SimpleNamespace
spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
state, config, old, new = map(Path, sys.argv[2:6])
native, case = sys.argv[6], sys.argv[7]
worker.cmw.account_verified = lambda *_: True
worker.trust_workspace = lambda *_: None
events = []
(state / "workspace").write_text(str(old))
running = {"alive": True, "tmux": case == "survives"}
def stop():
    events.append("stop")
    running["tmux"] = running["alive"] = case == "survives"
worker.unit_ended = lambda name: not running["alive"]
worker.native_processes = lambda session: running["alive"]
console = SimpleNamespace(state=state, owned_server=lambda: True, name="fixture-console-unit",
                          server_pid=lambda: 4242 if running["tmux"] else None,
                          running_session=lambda: native if running["tmux"] else None,
                          screen=lambda: "header\n" + "\u2500" * 20 + "\n\u276f \n" + "\u2500" * 20 + "\nfooter",
                          server_alive=lambda: running["tmux"], working=lambda: False, stop=stop,
                          start=lambda *_: events.append("start"), ready=lambda **_: True,
                          session_file=lambda: state / "native-session")
start_frame = worker.cmw.frame(3)
coordinates = {key: start_frame[key] for key in ("schema", "inputId", "sessionId")}
def outcome(value):
    worker.cmw.send(coordinates, "outcome", outcome=value)
worker.run_turn({"workspace": str(new)}, "fixture-scope", str(config), {}, start_frame, coordinates,
                outcome, console, False, None)
(state / "events.json").write_text(json.dumps(events))
"""
        for case, expected_events in (("silent", []), ("survives", ["stop"])):
            with self.subTest(case=case), TemporaryDirectory(prefix="claude-console-guard-") as root:
                base = Path(root)
                state, config, old, new = base / "state", base / "config", base / "old", base / "new"
                for path in (state, config, old, new):
                    path.mkdir()
                native = str(uuid4())
                project = config / "projects" / re.sub(r"[^A-Za-z0-9-]", "-", str(old))
                project.mkdir(parents=True)
                (project / (native + ".jsonl")).write_text(json.dumps({"sessionId": native, "type": "user"}) + "\n")
                coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                child = subprocess.Popen(
                    ["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE), str(state), str(config), str(old),
                     str(new), native, case], stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
                with child:
                    try:
                        send(child, dict(**coords, type="start", freshNativeSessionId=str(uuid4()),
                                         text="Fixture original", humanOriginal=True, workspace=str(new),
                                         resume={"sessionId": native, "scope": "a" * 64},
                                         relocation={"sessionId": native, "from": str(old)}))
                        self.assertEqual(read(child)["outcome"],
                                         {"phase": "not_submitted", "reason": "console_stop_unconfirmed"})
                        self.assertEqual(child.wait(timeout=4), 0)
                    finally:
                        if child.poll() is None:
                            child.kill()
                self.assertEqual(json.loads((state / "events.json").read_text()), expected_events)
                self.assertTrue((project / (native + ".jsonl")).exists(), "the history did not move")

    def test_relocate_everywhere_guards_each_effective_move_and_refuses_all_or_none(self):
        spec = importlib.util.spec_from_file_location("cmw_guard", CONSOLE.with_name("code-mode-worker.py"))
        cmw = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(cmw)
        src, dst = "/topics/shared", "/topics/Design--1-2/project"

        class Refused(Exception):
            pass

        def refuse():
            raise Refused()
        with TemporaryDirectory(prefix="claude-relocation-guard-") as root:
            native = str(uuid4())
            configs = [str(Path(root) / name) for name in ("served", "earlier", "other")]
            for config in configs[:2]:
                path = cmw.workspace_transcript(config, src, native)
                path.parent.mkdir(parents=True)
                path.write_text("history\n")
            # A refusal with two movable copies moves none.
            with self.assertRaises(Refused):
                cmw.relocate_everywhere(configs, src, dst, native, guard=refuse)
            for config in configs[:2]:
                self.assertTrue(cmw.workspace_transcript(config, src, native).is_file())
                self.assertFalse(cmw.workspace_transcript(config, dst, native).exists())
            # The guard decides once per batch: the writer reappearing after
            # it passed (a second call would refuse) and a copy appearing
            # late are both covered by that one proof; nothing is half moved.
            calls = []
            def once_then_refuse():
                calls.append(1)
                if len(calls) > 1:
                    raise Refused()
                late = cmw.workspace_transcript(configs[2], src, native)
                late.parent.mkdir(parents=True)
                late.write_text("history\n")
            moved = cmw.relocate_everywhere(configs, src, dst, native, guard=once_then_refuse)
            self.assertEqual([result for _, result in moved], ["relocated", "relocated", "relocated"])
            self.assertEqual(len(calls), 1)
            # A retry after everything moved calls no guard (nothing effective).
            self.assertEqual([r for _, r in cmw.relocate_everywhere(configs, src, dst, native, guard=refuse)],
                             ["already", "already", "already"])
            # A crash between two copies: the retry finishes the unmoved one.
            os.link(cmw.workspace_transcript(configs[1], dst, native), cmw.workspace_transcript(configs[1], src, native))
            calls.clear()
            self.assertEqual([r for _, r in cmw.relocate_everywhere(configs, src, dst, native, guard=lambda: calls.append(1))],
                             ["already", "relocated", "already"])
            self.assertEqual(len(calls), 1)
            # The guard is required: no caller moves without one.
            with self.assertRaises(TypeError):
                cmw.relocate_everywhere(configs, src, dst, native)

    def test_console_start_fault_settles_only_this_topic_as_not_submitted(self):
        # 2026-12-05: an adapter fault while (re)starting a console made every
        # Claude topic that needed a console exit without an outcome.
        harness = r"""import importlib.util, json, sys
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
state, config, workspace = map(Path, sys.argv[2:5])
worker.cmw.account_verified = lambda *_: True
worker.trust_workspace = lambda *_: None
worker.launch_command = lambda *_: ["claude"]
events = []
def start(command, workspace, env):
    events.append("start")
    raise AttributeError("'Console' object has no attribute 'socket'")
console = SimpleNamespace(state=state, unit_status=lambda: SimpleNamespace(stdout="inactive"),
                          running_session=lambda: None, start=start,
                          stop=lambda: events.append("stop"), server_alive=lambda: False,
                          session_file=lambda: state / "native-session")
start_frame = worker.cmw.frame(3)
coordinates = {key: start_frame[key] for key in ("schema", "inputId", "sessionId")}
def outcome(value):
    worker.cmw.send(coordinates, "outcome", outcome=value)
worker.run_turn({"workspace": str(workspace)}, "fixture-scope", str(config), {}, start_frame,
                coordinates, outcome, console, False, None)
(state / "events.json").write_text(json.dumps(events))
"""
        with TemporaryDirectory(prefix="claude-console-start-fault-") as root:
            base = Path(root)
            state, config, workspace = base / "state", base / "config", base / "workspace"
            for path in (state, config, workspace):
                path.mkdir()
            coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
            child = subprocess.Popen(
                ["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE), str(state), str(config), str(workspace)],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0,
            )
            with child:
                try:
                    send(child, dict(**coords, type="start", freshNativeSessionId=str(uuid4()),
                                     text="Fixture original", humanOriginal=True, workspace=str(workspace)))
                    settled = read(child)
                    # No prepare_submission: the original provably never reached Claude.
                    self.assertEqual(settled["type"], "outcome")
                    self.assertEqual(settled["outcome"], dict(phase="not_submitted", reason="console_start_failed"))
                    self.assertEqual(child.wait(timeout=4), 0)
                finally:
                    if child.poll() is None:
                        child.kill()
            self.assertEqual(json.loads((state / "events.json").read_text()), ["start", "stop"])
            failure = json.loads((state / "startup-failure.json").read_text())
            self.assertEqual(failure["error"], "AttributeError")
            self.assertEqual(os.stat(state / "startup-failure.json").st_mode & 0o777, 0o600)

    def test_console_start_uses_one_initialized_socket(self):
        # The start wait and every tmux client call must name the same socket.
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        worker = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(worker)
        with TemporaryDirectory(prefix="claude-console-socket-") as root:
            worker.STATE_ROOT = Path(root)
            console = worker.Console("socket-fixture")
            calls = []

            def run(argv, **_):
                calls.append(list(argv))
                return subprocess.CompletedProcess(argv, 0, "", "")
            clock = iter([0.0, 0.0, 99.0, 99.0])
            with patch.object(worker.subprocess, "run", run), \
                    patch.object(worker.time, "monotonic", lambda: next(clock)), \
                    patch.object(worker.time, "sleep", lambda _: None):
                with self.assertRaisesRegex(ValueError, "did not start"):
                    console.start(["claude"], root, {})
            server = next(call for call in calls if call[0] == "systemd-run")
            client = next(call for call in calls if call[0] == "/usr/bin/tmux")

            def socket_of(argv):
                # Either an explicit socket path (-S) or a named server (-L), after any other flags.
                args = argv[argv.index("/usr/bin/tmux") + 1:]
                if "-S" in args:
                    return Path(args[args.index("-S") + 1])
                return Path(f"/tmp/tmux-{os.getuid()}") / args[args.index("-L") + 1]
            self.assertEqual(socket_of(server), console.socket)
            self.assertEqual(socket_of(client), console.socket)

    def test_console_start_launches_long_commands_through_a_private_script(self):
        # tmux refuses commands longer than its message limit ("command too
        # long"); a long standing identity in --system-prompt exceeded it
        # (Cuevanico, 2026-12-11). The pane runs a short /bin/sh launch.sh.
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        worker = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(worker)
        identity = "Standing identity 'quoted' $HOME \\n " + "x" * 40_000
        command = ["/usr/bin/claude", "--system-prompt", identity]
        env = {"HOME": "/home/fixture", "TERM": "xterm-256color"}
        with TemporaryDirectory(prefix="claude-console-launch-") as root:
            worker.STATE_ROOT = Path(root)
            console = worker.Console("launch-fixture")
            calls = []
            with patch.object(worker.subprocess, "run",
                              lambda argv, **_: subprocess.CompletedProcess(argv, 0, "", "")), \
                    patch.object(console, "server_pid", return_value=None), \
                    patch.object(console, "owned_server", return_value=True), \
                    patch.object(console, "server_alive", return_value=True), \
                    patch.object(console, "clear_stale_socket"), \
                    patch.object(console, "tmux", side_effect=lambda *args, **_: calls.append(args)):
                console.start(command, root, env)
            (new_session,) = [call for call in calls if call[0] == "new-session"]
            script = console.state / "launch.sh"
            self.assertEqual(new_session[-1], "/bin/sh " + shlex.quote(str(script)))
            self.assertLess(len(" ".join(new_session)), 1024)
            self.assertEqual(os.stat(script).st_mode & 0o777, 0o700)
            first, *rest = script.read_text().splitlines()
            self.assertEqual(shlex.split(first),
                             ["/usr/bin/env", "-i", "HOME=/home/fixture", "TERM=xterm-256color", *command])
            self.assertEqual(rest, ["echo CLAUDE_EXITED=$?", "sleep 300"])
            # A restart replaces the script rather than appending to it.
            with patch.object(worker.subprocess, "run",
                              lambda argv, **_: subprocess.CompletedProcess(argv, 0, "", "")), \
                    patch.object(console, "server_pid", return_value=None), \
                    patch.object(console, "owned_server", return_value=True), \
                    patch.object(console, "server_alive", return_value=True), \
                    patch.object(console, "clear_stale_socket"), \
                    patch.object(console, "tmux"):
                console.start(["/usr/bin/claude"], root, {})
            self.assertEqual(script.read_text().splitlines()[0], "/usr/bin/env -i /usr/bin/claude")

    def _modules(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        console = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(console)
        return console

    def test_continuity_block_precedes_the_exact_original_once(self):
        cmw = self._modules().cmw
        text = "Gateway-authored continuity block.\nObserver summary."
        seed = dict(migrationId=str(uuid4()), sha256=hashlib.sha256(text.encode()).hexdigest(), text=text)
        start = dict(inputId=str(uuid4()), humanOriginal=True, continuitySeed=seed)
        packet = cmw.contextual_packet(start, "Continue the work.")
        prefix = f"[Gateway original {start['inputId']}]\n"
        block = cmw.continuity_text(seed)
        self.assertTrue(packet.startswith(prefix + block + "\n[paired-human text]\nContinue the work.\n"))
        self.assertEqual(packet.count("[Gateway continuity block"), 1)
        self.assertIn("not text from the paired human", block)
        self.assertTrue(block.endswith(text + "\n[end Gateway continuity block]"))
        # Without a seed the ordinary packet is unchanged.
        plain = dict(start)
        del plain["continuitySeed"]
        self.assertEqual(cmw.contextual_packet(plain, "Continue the work."), prefix + "Continue the work.")
        for bad in (dict(seed, sha256="0" * 64), dict(seed, extra=1), dict(seed, migrationId="x"),
                    dict(seed, text="[Gateway original 1]", sha256=hashlib.sha256(b"[Gateway original 1]").hexdigest())):
            with self.assertRaises(ValueError):
                cmw.continuity_seed(dict(start, continuitySeed=bad))
        for flag in ("nativeGoalCommand", "handoffAcknowledgement"):
            with self.assertRaises(ValueError):
                cmw.continuity_seed(dict(start, **{flag: True}))

    def test_console_topic_key_is_the_gateway_session_id(self):
        cmw = self._modules().cmw
        self.assertEqual(cmw.topic_key(76), "76")
        self.assertEqual(cmw.topic_key("79"), "79")
        for bad in ("0", "-1", "t79", True, None, 0):
            with self.assertRaises(ValueError):
                cmw.topic_key(bad)

    def test_workspace_lease_and_sibling_console_guard(self):
        console = self._modules()
        with TemporaryDirectory(prefix="claude-console-lease-") as root:
            console.STATE_ROOT = Path(root) / "state"
            workspace = Path(root) / "shared checkout"
            workspace.mkdir()
            first = console.workspace_lease(str(workspace))
            self.assertIsNotNone(first)
            self.assertIsNone(console.workspace_lease(str(workspace)))
            other = Path(root) / "other"
            other.mkdir()
            second = console.workspace_lease(str(other))
            self.assertIsNotNone(second)
            os.close(second)
            os.close(first)
            again = console.workspace_lease(str(workspace))
            self.assertIsNotNone(again)
            os.close(again)

            mine = console.Console("79")
            sibling = console.Console("63")
            (sibling.state / "workspace").write_text(str(workspace))
            unrelated = console.Console("70")
            (unrelated.state / "workspace").write_text(str(other))
            with (patch.object(console.Console, "server_alive", return_value=True),
                  patch.object(console.Console, "working", return_value=True)):
                self.assertEqual(console.sibling_working(mine, str(workspace)), "63")
                self.assertEqual(console.sibling_working(sibling, str(workspace)), None)
            with (patch.object(console.Console, "server_alive", return_value=True),
                  patch.object(console.Console, "working", return_value=False)):
                self.assertIsNone(console.sibling_working(mine, str(workspace)))

    def test_console_refuses_a_mismatched_key_and_a_busy_shared_workspace(self):
        harness = r"""import importlib.util, sys
from pathlib import Path
spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
worker.STATE_ROOT = Path(sys.argv[2])
worker.LEASE_PRECOMMIT_SECONDS = 0.3
worker.LEASE_POLL_SECONDS = 0.05
worker.run_turn = lambda *args: args[6]({"phase": "not_submitted", "reason": "fixture_reached_turn"
                                         + ("_after_workspace" if worker.PENDING_WORKSPACE_LEASE else "")})
worker.main(sys.argv[3])
"""
        console = self._modules()
        with TemporaryDirectory(prefix="claude-console-key-") as root:
            base = Path(root)
            state = base / "state"
            workspace = base / "shared"
            workspace.mkdir()
            body = {"beingRef": "fixture"}
            profile = base / "profile.json"

            def invoke(topic, start_topic, lease=None, human=True, **extra):
                profile.write_text(json.dumps({"binary": "/bin/true", "home": root, "workspace": str(workspace),
                    "topicId": topic, "model": "fixture", "subscriptionEmail": "fixture@example.invalid",
                    "body": body, **({} if lease is None else {"workspaceLease": lease})}))
                profile.chmod(0o600)
                with subprocess.Popen(["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE), str(state),
                                       str(profile)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                      bufsize=0) as child:
                    coordinates = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                    send(child, dict(**coordinates, type="start", freshNativeSessionId=str(uuid4()),
                                     text="Fixture original", humanOriginal=human, body=body,
                                     topicId=start_topic, **extra))
                    result = read(child)["outcome"]
                    self.assertEqual(child.wait(timeout=4), 0)
                    return result["reason"]

            # A profile keyed by the Telegram topic never serves the Gateway session.
            self.assertEqual(invoke("466359", "79"), "console_topic_mismatch")
            # An integer session ID is the same key.
            self.assertEqual(invoke(79, "79"), "fixture_reached_turn")
            self.assertEqual(invoke(79, "79", workspace=str(base)), "console_workspace_mismatch")
            self.assertEqual(invoke(79, "79", workspace=str(workspace)), "fixture_reached_turn")
            self.assertEqual(invoke(79, "79", continuitySeed={"migrationId": "x"}),
                             "console_continuity_seed_invalid")
            # Another console turn holds the shared workspace.
            console.STATE_ROOT = state
            held = console.workspace_lease(str(workspace))
            try:
                # The lease is the default: a human original is committed and
                # waits for the workspace, never refused.
                self.assertEqual(invoke(79, "79"), "fixture_reached_turn_after_workspace")
                self.assertEqual(invoke(79, "79", human=False), "console_workspace_busy")
                # A profile opts out with an explicit false and works concurrently.
                self.assertEqual(invoke(79, "79", lease=False), "fixture_reached_turn")
                self.assertEqual(invoke(79, "79", lease=True), "fixture_reached_turn_after_workspace")
                # Other routed work waits only within the preparation deadline.
                self.assertEqual(invoke(79, "79", lease=True, human=False), "console_workspace_busy")
            finally:
                os.close(held)
            self.assertEqual(invoke(79, "79", lease=True), "fixture_reached_turn")
            self.assertEqual(invoke(79, "79", lease=True, human=False), "fixture_reached_turn")

    def test_opted_in_workspace_lease_queues_until_the_holder_releases(self):
        console = self._modules()
        with TemporaryDirectory(prefix="claude-console-queue-") as root:
            console.STATE_ROOT = Path(root)
            console.LEASE_POLL_SECONDS = 0.05
            workspace = Path(root) / "shared"
            workspace.mkdir()
            mine = console.Console("79")
            held = console.workspace_lease(str(workspace))
            threading.Timer(0.4, os.close, args=(held,)).start()
            started = time.monotonic()
            acquired = console.await_workspace(mine, str(workspace))
            try:
                self.assertIsNotNone(acquired)
                self.assertGreaterEqual(time.monotonic() - started, 0.3)
            finally:
                os.close(acquired)
            # A bounded wait gives up without taking the lease.
            held = console.workspace_lease(str(workspace))
            try:
                self.assertIsNone(console.await_workspace(mine, str(workspace), limit=0.2))
            finally:
                os.close(held)
            with self.assertRaises(ValueError):
                profile = Path(root) / "bad.json"
                profile.write_text(json.dumps({"binary": "/bin/true", "home": root, "workspace": str(workspace),
                    "topicId": "79", "model": "fixture", "subscriptionEmail": "fixture@example.invalid",
                    "body": {}, "workspaceLease": "yes"}))
                profile.chmod(0o600)
                console.load_profile(str(profile))

    def test_waiting_turns_show_a_plain_notice_and_record_diagnostics(self):
        console = self._modules()
        with TemporaryDirectory(prefix="claude-console-notice-") as root:
            base = Path(root)
            calls = base / "calls"
            gateway = base / "gateway"
            gateway.write_text("#!/bin/sh\nprintf '%s\\n' \"$@\" >> " + shlex.quote(str(calls)) + "\n")
            gateway.chmod(0o700)
            profile = {"forward": {"chat": "100", "thread": "7", "gateway": str(gateway), "config": "-"}}
            self.assertTrue(console.console_notice(profile, "lease-wait-x", console.LEASE_NOTICE))
            argv = calls.read_text().splitlines()
            self.assertEqual(argv[:7], ["--control", "-", "topics", "console-output", "100", "7", str(UUID(argv[6]))])
            # The same notice has the same UUID, another turn's another one.
            for key in ("lease-wait-x", "lease-wait-y"):
                console.console_notice(profile, key, console.LEASE_NOTICE)
            sources = calls.read_text().splitlines()[6::8]
            self.assertEqual((sources[1], len(set(sources))), (sources[0], 2))
            self.assertEqual(base64.b64decode(argv[7]).decode(), console.LEASE_NOTICE)
            # Without a forward target nothing is published and nothing fails.
            self.assertFalse(console.console_notice({}, "x", "text"))
            self.assertFalse(console.console_notice({"forward": {**profile["forward"], "gateway": str(base / "missing")}},
                                                    "x", "text"))
            reset = int(datetime(2026, 1, 2, 0, 50, tzinfo=timezone.utc).timestamp())
            self.assertIn("hasta las 21:50 (hora de Argentina)", console.quota_notice({"resets_at": reset}))
            self.assertNotIn("hasta", console.quota_notice({}))
            for text in (console.LEASE_NOTICE, console.quota_notice({"resets_at": reset})):
                self.assertNotRegex(text, r"lease|quota|inputId|[0-9a-f]{8}-")
            waits = console.turn_wait_log(base)
            waits({"event": "lease_wait_start", "inputId": "i", "holder": "63"})
            entry = json.loads((base / "turn-waits.jsonl").read_text())
            self.assertEqual((entry["event"], entry["holder"]), ("lease_wait_start", "63"))
            self.assertIsInstance(entry["at"], float)

    def test_console_defaults_to_code_mode_and_the_workspace_lease(self):
        console = self._modules()
        with TemporaryDirectory(prefix="claude-console-defaults-") as root:
            path = Path(root) / "profile.json"

            def load(**extra):
                path.write_text(json.dumps({"binary": "/bin/true", "home": root, "workspace": root,
                    "topicId": "79", "model": "fixture", "subscriptionEmail": "fixture@example.invalid",
                    "body": {}, **extra}))
                path.chmod(0o600)
                return console.load_profile(str(path))[0]

            default = load()
            self.assertTrue(console.code_mode_requested(default))
            self.assertTrue(console.workspace_lease_requested(default))
            opted_out = load(codeMode=False, workspaceLease=False)
            self.assertFalse(console.code_mode_requested(opted_out))
            self.assertFalse(console.workspace_lease_requested(opted_out))
            self.assertTrue(console.code_mode_requested(load(codeMode=True)))
            with self.assertRaises(ValueError):
                load(codeMode="yes")
            # The launch environment follows the same default.
            env = console.cmw.launcher.environment(console.code_mode_requested(default))
            self.assertEqual(env["CLAUDE_CODE_EXPERIMENTAL_CODE_MODE"], "1")

    def test_console_carries_the_continuity_block_and_defers_it_past_commands(self):
        harness = r"""import importlib.util, json, sys
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
state = Path(sys.argv[2])
native = sys.argv[3]
transcript = state / "transcript.jsonl"
worker.cmw.workspace_transcript = lambda *_: transcript
worker.cmw.account_verified = lambda *_: True

def paste(packet):
    (state / "pasted").write_text(packet)
    root, answer, summary = [str(uuid4()) for _ in range(3)]
    rows = [
        dict(type="user", uuid=root, message={"content": packet}),
        dict(type="assistant", uuid=answer, parentUuid=root,
             message={"content": "Native answer", "stop_reason": "end_turn"}),
        dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=answer,
             preventedContinuation=False),
        dict(type="system", subtype="turn_duration", parentUuid=summary),
    ]
    transcript.write_text("".join(json.dumps(dict(sessionId=native, **row)) + "\n" for row in rows))

console = SimpleNamespace(state=state, unit_status=lambda: SimpleNamespace(stdout="active"),
                          owned_server=lambda: True, working=lambda: False,
                          running_session=lambda: native, screen=lambda: "", paste=paste,
                          server_alive=lambda: True)
start = worker.cmw.frame(3)
coordinates = {key: start[key] for key in ("schema", "inputId", "sessionId")}
def outcome(value):
    worker.cmw.send(coordinates, "outcome", outcome=value)
worker.run_turn({"workspace": str(state)}, "fixture-scope", "", {}, start, coordinates, outcome,
                console, False, None)
"""
        text = "Gateway-authored continuity block.\nObserver summary."
        seed = dict(migrationId=str(uuid4()), sha256=hashlib.sha256(text.encode()).hexdigest(), text=text)
        for original in ("Continue the work.", "/compact"):
            with TemporaryDirectory(prefix="claude-console-seed-") as root:
                native = str(uuid4())
                coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                child = subprocess.Popen(
                    ["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE), root, native],
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0,
                )
                with child:
                    try:
                        send(child, dict(**coords, type="start", freshNativeSessionId=native,
                                         text=original, humanOriginal=True, continuitySeed=seed))
                        first = read(child)
                        if original.startswith("/"):
                            self.assertEqual(first["outcome"], dict(phase="not_submitted",
                                                                    reason="console_continuity_seed_command_turn"))
                            self.assertFalse((Path(root) / "pasted").exists())
                        else:
                            self.assertEqual(first["type"], "prepare_submission")
                            send(child, dict(**coords, type="submission_decision", committed=True))
                            self.assertEqual(read(child)["outcome"]["phase"], "completed")
                            pasted = (Path(root) / "pasted").read_text()
                            self.assertTrue(pasted.startswith(f"[Gateway original {coords['inputId']}]\n"
                                                              f"[Gateway continuity block {seed['migrationId']}"))
                            self.assertIn(text + "\n[end Gateway continuity block]\n[paired-human text]\n"
                                          "Continue the work.\n", pasted)
                        self.assertEqual(child.wait(timeout=4), 0)
                    finally:
                        if child.poll() is None:
                            child.kill()


QUOTA_HARNESS = r"""import importlib.util, json, sys
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
state = Path(sys.argv[2])
native = sys.argv[3]
scenario = sys.argv[4]
transcript = state / "transcript.jsonl"
worker.cmw.workspace_transcript = lambda *_: transcript
worker.cmw.account_verified = lambda *_: True
limit = {"status": "rejected", "resetsAt": 1796316000, "rateLimitType": "five_hour"}

def refusal(parent):
    return dict(type="assistant", uuid=str(uuid4()), parentUuid=parent, error="rate_limit",
                isApiErrorMessage=True, quotaLimits=limit,
                message={"model": "<synthetic>", "stop_reason": "stop_sequence",
                         "content": [{"type": "text", "text": "You've hit your 5-hour limit"}]})

def paste(packet):
    (state / "pasted.txt").write_text(packet)
    root = str(uuid4())
    rows = [dict(type="user", uuid=root, message={"content": packet})]
    parent = root
    if scenario == "after-work":
        work = str(uuid4())
        rows.append(dict(type="assistant", uuid=work, parentUuid=root,
                         message={"model": "claude-fixture", "content": [{"type": "tool_use", "name": "Read"}]}))
        parent = work
    rows.append(refusal(parent))
    rows.append(dict(type="system", subtype="turn_duration", uuid=str(uuid4()), parentUuid=rows[-1]["uuid"]))
    with transcript.open("a") as out:
        out.write("".join(json.dumps(dict(sessionId=native, **row)) + "\n" for row in rows))

quota_footer = '''❯
────────────────────────────────────────────────────────────────
  ⚠ Usage limit reached · limit resets 12:50am · clau.de/wrap-up
    Continuing automatically at 12:50am · Esc to cancel
'''
waiting = scenario == "native-retry-timer"
console = SimpleNamespace(state=state, unit_status=lambda: SimpleNamespace(stdout="active"),
                          owned_server=lambda: True,
                          running_session=lambda: native, screen=lambda: quota_footer if waiting else "", paste=paste,
                          key=lambda _: None,
                          server_alive=lambda: True, working=lambda: waiting)
start = worker.cmw.frame(3)
coordinates = {key: start[key] for key in ("schema", "inputId", "sessionId")}
def outcome(value):
    worker.cmw.send(coordinates, "outcome", outcome=value)
worker.run_turn({"workspace": str(state)}, "fixture-scope", "", {}, start, coordinates, outcome,
                console, False, None)
"""


def load_console():
    spec = importlib.util.spec_from_file_location("console", CONSOLE)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class ConsoleEntryProfile(unittest.TestCase):
    """The general conversation's console: identity rank, MCP parity and strict selection."""

    def test_identity_first_becomes_the_system_prompt(self):
        console = load_console()
        start = dict(standingIdentity="Fixture identity.", sessionInstructions="Fixture startup.")
        binary = "/nonexistent/claude"
        appendix = console.cmw.operating_appendix(binary).rstrip()
        self.assertEqual(console.system_prompt_options(start, binary),
                         ["--append-system-prompt", "Fixture identity.\n\nFixture startup."])
        self.assertEqual(console.system_prompt_options(dict(start, standingIdentityFirst=True), binary),
                         ["--system-prompt", "Fixture identity.\n\n" + appendix,
                          "--append-system-prompt", "Fixture startup."])
        self.assertEqual(console.system_prompt_options(dict(standingIdentity="Only.", standingIdentityFirst=True), binary),
                         ["--system-prompt", "Only.\n\n" + appendix])
        self.assertEqual(console.system_prompt_options(dict(standingIdentityFirst=True), binary), [])
        self.assertEqual(console.cmw.system_options(dict(standingIdentity="Only.", standingIdentityFirst=True), binary),
                         ["--system-prompt", "Only.\n\n" + appendix])
        self.assertEqual(console.cmw.system_options(dict(standingIdentity="Only."), binary),
                         ["--append-system-prompt", "Only."])

    def test_identity_first_appendix_follows_the_installed_version(self):
        cmw = load_console().cmw
        with TemporaryDirectory(prefix="claude-appendix-") as root:
            directory = Path(root)
            for version in ("2.1.9", "2.1.300", "2.2.0"):
                (directory / f"claude-code-{version}.md").write_text(version)
            (directory / "claude-code-2.1.300.source.json").write_text("{}")
            for installed, expected in [((2, 1, 300), "2.1.300"), ((2, 1, 331), "2.1.300"),
                                        ((2, 1, 10), "2.1.9"), ((1, 0, 0), "2.2.0"), (None, "2.2.0")]:
                cmw._installed_versions["fixture-binary"] = installed
                self.assertEqual(cmw.operating_appendix("fixture-binary", directory), expected)
        # Every shipped appendix is non-empty and has its captured source.
        for path in cmw.APPENDIX_DIRECTORY.glob("claude-code-*.md"):
            self.assertTrue(path.read_text().strip())
            self.assertTrue(path.with_name(path.name[:-3] + ".source.json").is_file())

    def test_extra_servers_and_strict_selection_reach_the_console(self):
        console = load_console()
        with TemporaryDirectory(prefix="claude-console-entry-") as root:
            state = Path(root)
            skills = state / "skills"
            (skills / "daimon-chat").mkdir(parents=True)
            extra = {"docs": {"type": "http", "url": "https://docs.example.invalid/mcp"},
                     "tool": {"command": "/usr/bin/true", "args": ["mcp"], "env": {"A": "b"}}}
            profile = dict(binary="/usr/bin/claude", home=root, workspace=root, topicId="28", model="fixture",
                           subscriptionEmail="fixture@example.invalid", body={}, mcpServers=extra,
                           strictMcpConfig=True, sharedSkillsDirectory=str(skills),
                           matrixStatusCommand=["/usr/bin/true"])
            command = console.launch_command(profile, str(uuid4()), False, state,
                                             dict(standingIdentity="Fixture identity.", standingIdentityFirst=True))
            self.assertIn("--strict-mcp-config", command)
            self.assertTrue(command[command.index("--system-prompt") + 1].startswith("Fixture identity.\n\n"))
            self.assertTrue((state / "shared-skills" / "skills" / "daimon-chat").is_dir())
            servers = json.loads((state / "mcp.json").read_text())["mcpServers"]
            self.assertEqual(set(servers), {"docs", "tool", "matrix", "gateway"})
            self.assertEqual(servers["tool"], {"type": "stdio", **extra["tool"]})
            self.assertEqual(servers["docs"], extra["docs"])
            del profile["strictMcpConfig"]
            self.assertNotIn("--strict-mcp-config", console.launch_command(profile, str(uuid4()), False, state, {}))

    def test_a_pooled_console_loads_only_the_canonical_plugins(self):
        console = load_console()
        with TemporaryDirectory(prefix="claude-console-entry-") as root:
            base = Path(root)
            state, profile_dir, slot = base / "state", base / "claude-profile", base / "ai002" / "config"
            for path in (state, profile_dir, slot):
                path.mkdir(parents=True, mode=0o700)
            (base / "pool-state").mkdir(mode=0o700)
            (profile_dir / "settings.json").write_text(json.dumps({"enabledPlugins": {"lsp-a@m": True}}))
            (slot / "settings.json").write_text(json.dumps({"enabledPlugins": {"lsp-x@m": True}}))
            pool = base / "pool.json"
            pool.write_text(json.dumps({"binary": "/usr/bin/claude", "stateDirectory": str(base / "pool-state"),
                                        "accounts": [{"email": "a@example.invalid",
                                                      "configurationDirectory": str(slot)}]}))
            pool.chmod(0o600)
            profile = dict(binary="/usr/bin/claude", home=root, workspace=root, topicId="28", model="fixture",
                           subscriptionEmail="a@example.invalid", body={}, matrixStatusCommand=["/usr/bin/true"],
                           accountPoolFile=str(pool), configurationDirectory=str(slot))
            command = console.launch_command(profile, str(uuid4()), False, state, {})
            settings = json.loads(Path(command[command.index("--settings") + 1]).read_text())
            self.assertEqual(settings["enabledPlugins"], {"lsp-a@m": True, "lsp-x@m": False})
            self.assertIn("Stop", settings["hooks"])
            (profile_dir / "settings.json").unlink()
            command = console.launch_command(profile, str(uuid4()), False, state, {})
            self.assertNotIn("enabledPlugins", json.loads(Path(command[command.index("--settings") + 1]).read_text()))

    def test_profile_refuses_unsafe_extra_servers(self):
        console = load_console()
        with TemporaryDirectory(prefix="claude-console-entry-") as root:
            path = Path(root) / "profile.json"
            base = dict(binary="/usr/bin/claude", home=root, workspace=root, topicId="28", model="fixture",
                        subscriptionEmail="fixture@example.invalid", body={})

            def load(**extra):
                path.write_text(json.dumps(dict(base, **extra)))
                path.chmod(0o600)
                return console.load_profile(path)[0]
            self.assertEqual(load(strictMcpConfig=True, mcpServers={"docs": {"type": "http",
                             "url": "https://docs.example.invalid/mcp"}})["strictMcpConfig"], True)
            for bad in ({"hmk": {"command": "/usr/bin/true"}}, {"gateway": {"command": "/usr/bin/true"}},
                        {"x": {"command": "relative"}}, {"x": {"type": "http", "url": "http://plain"}},
                        {"x": {"command": "/usr/bin/true", "cwd": "/"}}, {"x": {"type": "ws", "url": "https://a"}}):
                with self.assertRaises(ValueError):
                    load(mcpServers=bad)
            with self.assertRaises(ValueError):
                load(strictMcpConfig="yes")
            # An unknown key is named, so a body sees which key it must remove
            # (Eko tried the ACP workers' bodyGuidanceFile, 2026-12-12).
            with self.assertRaisesRegex(ValueError, r"^Invalid console profile; unknown: bodyGuidanceFile$"):
                load(bodyGuidanceFile="/home/eko/SOUL.md")
            path.write_text(json.dumps({k: v for k, v in base.items() if k != "model"}))
            with self.assertRaisesRegex(ValueError, r"^Invalid console profile; missing: model$"):
                console.load_profile(path)


class ConsoleStandingIdentityReadback(unittest.TestCase):
    """A resident console outlives identity revisions; the worker reads the
    running Claude process back and restarts an idle stale one."""

    def test_stale_identity_is_read_from_the_running_command_line(self):
        console = load_console()
        binary = "/nonexistent/claude"
        first = dict(standingIdentity="Current identity.\n", standingIdentityFirst=True)
        appended = dict(standingIdentity="Current identity.\n")
        launched = console.system_options_in(
            ["claude", "--resume", "x", *console.system_prompt_options(dict(first, sessionInstructions="Topic."), binary),
             "--effort", "high"])
        self.assertEqual(set(launched), {"--system-prompt", "--append-system-prompt"})
        self.assertFalse(console.standing_identity_stale(launched, first, binary))
        # Session instructions may vary by turn kind; only the identity decides.
        self.assertFalse(console.standing_identity_stale(launched, dict(first, sessionInstructions="Other."), binary))
        old_first = console.system_options_in(console.system_prompt_options(
            dict(first, standingIdentity="Previous identity.\n"), binary))
        self.assertTrue(console.standing_identity_stale(old_first, first, binary))
        # Started at the append rank before identity first was selected.
        old_rank = console.system_options_in(console.system_prompt_options(appended, binary))
        self.assertTrue(console.standing_identity_stale(old_rank, first, binary))
        self.assertFalse(console.standing_identity_stale(old_rank, appended, binary))
        self.assertTrue(console.standing_identity_stale(launched, appended, binary))
        self.assertTrue(console.standing_identity_stale({}, first, binary))
        # Unreadable process or no identity selected: never restart for it.
        self.assertFalse(console.standing_identity_stale(None, first, binary))
        self.assertFalse(console.standing_identity_stale(old_first, {}, binary))

    IDLE = "────────────────\n❯ \n────────────────\n  ? for shortcuts\n"

    def run_resident(self, launched_identity, working=False, **fixture):
        harness = r"""import importlib.util, json, sys
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
state, config, workspace = map(Path, sys.argv[2:5])
native, launched_identity = sys.argv[5], sys.argv[6]
fixture = json.loads(sys.argv[7])
working = fixture.get("working", False)
binary = "/nonexistent/claude"
worker.active_subagents = lambda *_: fixture.get("subagents", 0)
worker.cmw.account_verified = lambda *_: True
worker.trust_workspace = lambda *_: None
events = []
worker.launch_command = lambda profile, native, resume, *_: events.append(["launch", native, resume]) or ["claude"]
(state / "workspace").write_text(str(workspace))
transcript = worker.cmw.workspace_transcript(config, str(workspace), native)

def paste(packet):
    root, answer, summary = [str(uuid4()) for _ in range(3)]
    rows = [
        dict(type="user", uuid=root, message={"content": packet}),
        dict(type="assistant", uuid=answer, parentUuid=root,
             message={"content": "Native answer", "stop_reason": "end_turn"}),
        dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=answer,
             preventedContinuation=False),
        dict(type="system", subtype="turn_duration", parentUuid=summary),
    ]
    with transcript.open("a") as out:
        out.write("".join(json.dumps(dict(sessionId=native, **row)) + "\n" for row in rows))

def readback():
    events.append(["readback"])
    return worker.system_options_in(worker.system_prompt_options(
        dict(standingIdentity=launched_identity, standingIdentityFirst=True), binary))
console = SimpleNamespace(state=state, owned_server=lambda: True,
                          running_session=lambda: native, screen=lambda: fixture["screen"], paste=paste,
                          server_alive=lambda: True, working=lambda: working,
                          attached_clients=lambda: fixture.get("clients", 0),
                          stop=lambda: events.append(["stop"]),
                          start=lambda command, workspace, env: events.append(["start", workspace]),
                          ready=lambda **_: True, launched_system_options=readback,
                          session_file=lambda: state / "native-session")
start_frame = worker.cmw.frame(3)
coordinates = {key: start_frame[key] for key in ("schema", "inputId", "sessionId")}
def outcome(value):
    worker.cmw.send(coordinates, "outcome", outcome=value)
worker.run_turn({"workspace": str(workspace), "binary": binary}, "fixture-scope", str(config), {}, start_frame,
                coordinates, outcome, console, False, None)
(state / "events.json").write_text(json.dumps(events))
"""
        with TemporaryDirectory(prefix="claude-console-identity-") as root:
            base = Path(root)
            state, config, workspace = base / "state", base / "config", base / "workspace"
            for path in (state, config, workspace):
                path.mkdir()
            native = str(uuid4())
            project = config / "projects" / re.sub(r"[^A-Za-z0-9-]", "-", str(workspace))
            project.mkdir(parents=True)
            (project / (native + ".jsonl")).write_text(json.dumps({"sessionId": native, "type": "user"}) + "\n")
            coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
            child = subprocess.Popen(
                ["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE), str(state), str(config), str(workspace),
                 native, launched_identity,
                 json.dumps(dict({"screen": self.IDLE, "working": working}, **fixture))],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0,
            )
            with child:
                try:
                    send(child, dict(**coords, type="start", freshNativeSessionId=str(uuid4()),
                                     text="Fixture original", humanOriginal=True, workspace=str(workspace),
                                     standingIdentity="Current identity.\n", standingIdentityFirst=True,
                                     resume={"sessionId": native, "scope": "a" * 64}))
                    prepared = read(child)
                    self.assertEqual(prepared["nativeSessionId"], native)
                    send(child, dict(**coords, type="submission_decision", committed=True))
                    self.assertEqual(read(child)["outcome"],
                                     dict(phase="completed", sessionId=native, text="Native answer", steerSubmitted=[]))
                    self.assertEqual(child.wait(timeout=4), 0)
                finally:
                    if child.poll() is None:
                        child.kill()
            self.due_marker = (state / "identity-restart-due").exists()
            return native, str(workspace), json.loads((state / "events.json").read_text())

    def test_idle_console_with_a_previous_identity_restarts_on_the_same_transcript(self):
        native, workspace, events = self.run_resident("Previous identity.\n")
        self.assertEqual(events, [["readback"], ["launch", native, True], ["start", workspace]])

    def test_console_with_the_selected_identity_is_reused(self):
        _, _, events = self.run_resident("Current identity.\n")
        self.assertEqual(events, [["readback"]])

    def test_busy_console_is_not_restarted_for_its_identity(self):
        _, _, events = self.run_resident(
            "Previous identity.\n", working=True,
            screen="────────────────\n❯ \n────────────────\n  esc to interrupt\n")
        self.assertEqual(events, [["readback"]])

    def assert_restart_stays_due(self, **fixture):
        _, _, events = self.run_resident("Previous identity.\n", **fixture)
        # Read back, found busy, not stopped: the next idle turn restarts it.
        self.assertEqual(events, [["readback"]])
        self.assertTrue(self.due_marker)

    def test_console_with_background_subagents_is_not_restarted(self):
        self.assert_restart_stays_due(subagents=1)

    def test_console_with_background_shell_in_footer_is_not_restarted(self):
        self.assert_restart_stays_due(screen="────────────────\n❯ \n────────────────\n  1 shell · ↓ to view\n")

    def test_unreadable_screen_counts_as_busy(self):
        self.assert_restart_stays_due(screen="")

    def test_console_with_a_human_draft_is_not_restarted(self):
        self.assert_restart_stays_due(screen="────────────────\n❯ half-typed thought\n────────────────\n  ? for shortcuts\n")

    def test_console_with_an_attached_tmux_client_is_not_restarted(self):
        self.assert_restart_stays_due(clients=1)
        self.assert_restart_stays_due(clients=None)

    def test_restart_idle_requires_every_quiet_signal(self):
        worker = load_console()
        worker.active_subagents = lambda *_: 0
        idle = SimpleNamespace(screen=lambda: self.IDLE, attached_clients=lambda: 0)
        self.assertTrue(worker.restart_idle(idle, {}, "n"))
        self.assertFalse(worker.restart_idle(SimpleNamespace(screen=lambda: self.IDLE), {}, "n"))
        worker.active_subagents = lambda *_: 2
        self.assertFalse(worker.restart_idle(idle, {}, "n"))


class ConsoleQuota(unittest.TestCase):
    def test_detects_live_permission_modal_without_matching_plain_chat(self):
        console = load_console()
        screen = "Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel"
        self.assertTrue(console.permission_modal(screen))
        self.assertTrue(console.permission_modal(screen.replace("❯ 1", "  1").replace("   2", " ❯ 2")))
        self.assertFalse(console.permission_modal(screen.replace("Esc to cancel", "❯")))

    def test_steer_after_interrupt_is_left_unsent(self):
        with TemporaryDirectory(prefix="claude-console-quota-") as root:
            native = str(uuid4())
            frames = self.run_quota_turn("before-work", root, native, interrupt=True)
            self.assertEqual(frames[-1]["outcome"]["phase"], "interrupted")
            self.assertEqual((Path(root) / "pasted.txt").read_text().splitlines()[-1], "Fixture original")
            self.assertFalse(any(frame["type"] == "steer_accepted" for frame in frames))

    def test_native_retry_countdown_releases_collector_and_stays_resumable(self):
        # Game Mode, 2026-12-06: a refusal before work with Claude's countdown
        # armed was reported unbound, so Gateway never offered the failover to
        # an account with headroom and the session waited for the reset.
        with TemporaryDirectory(prefix="claude-console-quota-") as root:
            native = str(uuid4())
            frames = self.run_quota_turn("native-retry-timer", root, native)
            self.assertEqual(frames[-1]["outcome"], dict(
                phase="subscription_limited", sessionId=native,
                limit={"window": "five_hour", "resets_at": 1796316000},
                workObserved=False, terminalObserved=True, quotaResumeBound=True, steerSubmitted=[]))

    def test_armed_countdown_still_refuses_a_gateway_continuation(self):
        # Bound does not mean replayed: while the countdown is armed the
        # continuation is not submitted, so the native resume is never doubled.
        with TemporaryDirectory(prefix="claude-console-quota-") as root:
            native = str(uuid4())
            transcript = Path(root) / "transcript.jsonl"
            refusal = dict(sessionId=native, type="assistant", error="rate_limit",
                           quotaLimits={"status": "rejected", "resetsAt": 1796316000, "rateLimitType": "five_hour"},
                           message={"model": "<synthetic>", "content": []})
            transcript.write_text(json.dumps(refusal) + "\n")
            resume = {"resume": {"sessionId": native, "scope": "a" * 64, "quotaBoundary": True}}
            frames = self.run_quota_turn("native-retry-timer", root, native, prior=True, start_extra=resume)
            self.assertEqual(frames[-1]["outcome"], {"phase": "not_submitted",
                                                     "reason": "console_native_active_after_quota"})
            self.assertFalse((Path(root) / "pasted.txt").exists())

    def test_retry_footer_is_not_inferred_from_conversation_history(self):
        console = load_console()
        shown = ("❯\n────────────────\n  ⚠ Usage limit reached · limit resets 12:50am\n"
                 "    Continuing automatically at 12:50am · Esc to cancel")
        self.assertTrue(console.quota_waiting(type("Panel", (), {"screen": lambda _: shown})()))
        for panel in (shown + "\n✻ Working · Esc to interrupt",
                      shown + "\n❯\n────────────────\n  ready",
                      shown.replace("❯", "●")):
            self.assertFalse(console.quota_waiting(type("Panel", (), {"screen": lambda _: panel})()))

    def run_quota_turn(self, scenario, root, native, prior=None, start_extra=None, decide=True,
                       interrupt=False, input_id=None):
        coords = dict(schema=SCHEMA, inputId=input_id or str(uuid4()), sessionId=str(uuid4()))
        child = subprocess.Popen(
            ["/usr/bin/python3", "-B", "-c", QUOTA_HARNESS, str(CONSOLE), root, native, scenario],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0,
        )
        frames = []
        with child:
            try:
                send(child, dict(**coords, type="start", freshNativeSessionId=str(uuid4()) if prior else native,
                                 text="Fixture original", humanOriginal=True, **(start_extra or {})))
                first = read(child)
                frames.append(first)
                if first["type"] == "prepare_submission" and decide:
                    send(child, dict(**coords, type="submission_decision", committed=True,
                                     observeAcceptance=True, steering=interrupt,
                                     targetedInterrupt=interrupt))
                    if interrupt:
                        frames.append(read(child))
                        self.assertEqual(frames[-1]["type"], "steer_ready")
                        send(child, dict(**coords, type="interrupt"))
                        send(child, dict(**coords, type="steer", id=str(uuid4()), text="Must remain in Gateway"))
                    while frames[-1]["type"] != "outcome":
                        frames.append(read(child))
                self.assertEqual(child.wait(timeout=4), 0)
            finally:
                if child.poll() is None:
                    child.kill()
        return frames

    def test_native_quota_limit_reads_the_typed_refusal_first(self):
        console = load_console()
        row = dict(type="assistant", error="rate_limit", message={"model": "<synthetic>", "content": [
            {"type": "text", "text": "You've hit your 5-hour limit · resets 4:40pm (UTC)"}]})
        typed = dict(row, quotaLimits={"status": "rejected", "resetsAt": 1796316000, "rateLimitType": "five_hour"})
        self.assertEqual(console.native_quota_limit(typed), {"window": "five_hour", "resets_at": 1796316000})
        params = dict(row, apiErrorParams={"rate_limit_info": {
            "status": "rejected", "resetsAt": 1796316000, "rateLimitType": "seven_day"}})
        self.assertEqual(console.native_quota_limit(params), {"window": "seven_day", "resets_at": 1796316000})
        # 2026-12-03T13:25:50Z; the fixed UTC text resolves to the same day's 16:40.
        self.assertEqual(console.native_quota_limit(row, now=1796304350),
                         {"window": "five_hour", "resets_at": 1796316000})
        self.assertEqual(console.native_quota_limit(row, now=1796316001)["resets_at"], 1796316000 + 86400)
        weekly = dict(row, message={"model": "<synthetic>", "content": [
            {"type": "text", "text": "You've hit your weekly limit · resets 1am (UTC)"}]})
        self.assertEqual(console.native_quota_limit(weekly, now=1796304350), {"window": "seven_day"})
        for other in (dict(typed, isSidechain=True), dict(typed, error="overloaded"),
                      dict(typed, message={"model": "claude-fixture", "content": []}), dict(typed, type="user")):
            self.assertIsNone(console.native_quota_limit(other))

    def test_refusal_before_work_reports_a_resumable_quota_boundary(self):
        with TemporaryDirectory(prefix="claude-console-quota-") as root:
            native = str(uuid4())
            frames = self.run_quota_turn("before-work", root, native)
            self.assertEqual([frame["type"] for frame in frames],
                             ["prepare_submission", "input_accepted", "outcome"])
            self.assertEqual(frames[-1]["outcome"], dict(
                phase="subscription_limited", sessionId=native,
                limit={"window": "five_hour", "resets_at": 1796316000},
                workObserved=False, terminalObserved=True, quotaResumeBound=True, steerSubmitted=[]))

    def test_refusal_after_work_stays_unbound(self):
        with TemporaryDirectory(prefix="claude-console-quota-") as root:
            native = str(uuid4())
            outcome = self.run_quota_turn("after-work", root, native)[-1]["outcome"]
            self.assertEqual(outcome["phase"], "subscription_limited")
            self.assertTrue(outcome["workObserved"])
            self.assertFalse(outcome["quotaResumeBound"])

    def test_stopped_agents_are_listed_for_the_continuation(self):
        console = load_console()
        with TemporaryDirectory(prefix="claude-console-agents-") as root:
            transcript = Path(root) / "session.jsonl"
            agents = transcript.with_suffix("") / "subagents"
            agents.mkdir(parents=True)
            refused = dict(type="assistant", isSidechain=True, error="rate_limit")
            answered = dict(type="assistant", isSidechain=True, message={"content": "done"})
            for name, rows in (("agent-a5c6e0496a033859b", [answered, refused]),
                               ("agent-a7642218e9ec2ce25", [refused, answered]),
                               ("agent-../escape", [refused]), ("notes", [refused])):
                (agents / (name.replace("/", "_") + ".jsonl")).write_text(
                    "".join(json.dumps(row) + "\n" for row in rows))
            self.assertEqual(console.quota_stopped_agents(transcript), ["a5c6e0496a033859b"])
            packet = console.quota_continuation_packet("[Gateway original x]\nwork", transcript)
            self.assertTrue(packet.startswith("[Gateway original x]\nwork\n\n[Gateway resume context]\n"))
            self.assertIn(console.QUOTA_BOUNDARY_CONTEXT, packet)
            self.assertIn("a5c6e0496a033859b", packet)
            self.assertIn("SendMessage", packet)
            self.assertNotIn("a7642218e9ec2ce25", packet)
            self.assertEqual(console.quota_stopped_agents(Path(root) / "missing.jsonl"), [])

    def test_continuation_never_repeats_a_native_auto_continue(self):
        with TemporaryDirectory(prefix="claude-console-quota-") as root:
            native = str(uuid4())
            transcript = Path(root) / "transcript.jsonl"
            refusal = dict(sessionId=native, type="assistant", error="rate_limit",
                           quotaLimits={"status": "rejected", "resetsAt": 1796316000, "rateLimitType": "five_hour"},
                           message={"model": "<synthetic>", "content": []})
            resumed = dict(sessionId=native, type="assistant", message={"model": "claude-fixture", "content": []})
            transcript.write_text(json.dumps(refusal) + "\n" + json.dumps(resumed) + "\n")
            resume = {"resume": {"sessionId": native, "scope": "a" * 64, "quotaBoundary": True}}
            input_id = str(uuid4())
            submitted = dict(sessionId=native, type="user",
                             message={"role": "user", "content": f"[Gateway original {input_id}]\nwork"})
            transcript.write_text("".join(json.dumps(row) + "\n" for row in (submitted, refusal, resumed)))
            frames = self.run_quota_turn("before-work", root, native, prior=True,
                                         start_extra=resume, input_id=input_id)
            self.assertEqual(frames, [dict(schema=SCHEMA, inputId=frames[0]["inputId"],
                                           sessionId=frames[0]["sessionId"], type="outcome",
                                           outcome={"phase": "not_submitted",
                                                    "reason": "console_native_continued_after_quota"})])
            self.assertFalse((Path(root) / "pasted.txt").exists())

    def test_new_input_after_native_auto_continue_is_submitted_without_the_stale_boundary(self):
        # Game Mode, 2026-12-06/07: every new input after a quota cut carried the
        # boundary; the session had continued natively, so each was refused and
        # the boundary never cleared (176 failed turns).
        with TemporaryDirectory(prefix="claude-console-quota-") as root:
            native = str(uuid4())
            transcript = Path(root) / "transcript.jsonl"
            refusal = dict(sessionId=native, type="assistant", error="rate_limit",
                           quotaLimits={"status": "rejected", "resetsAt": 1796316000, "rateLimitType": "five_hour"},
                           message={"model": "<synthetic>", "content": []})
            resumed = dict(sessionId=native, type="assistant", message={"model": "claude-fixture", "content": []})
            transcript.write_text(json.dumps(refusal) + "\n" + json.dumps(resumed) + "\n")
            resume = {"resume": {"sessionId": native, "scope": "a" * 64, "quotaBoundary": True}}
            frames = self.run_quota_turn("before-work", root, native, prior=True, start_extra=resume)
            self.assertEqual(frames[0]["type"], "prepare_submission")
            pasted = (Path(root) / "pasted.txt").read_text()
            self.assertIn("Fixture original", pasted)
            self.assertNotIn("[Gateway resume context]", pasted)

    def test_native_received_input_reads_the_whole_transcript(self):
        console = load_console()
        with TemporaryDirectory(prefix="claude-console-quota-") as root:
            transcript = Path(root) / "transcript.jsonl"
            marker = "[Gateway original 11111111-2222-3333-4444-555555555555]"
            row = {"type": "user", "message": {"content": marker + "\nHola"}}
            quote = {"type": "user", "message": {"content": "[Gateway original other]\n" + marker + "\nHola"}}
            output = {"type": "user", "message": {"content": [{"type": "tool_result", "content": marker}]}}
            queued = {"type": "queue-operation", "operation": "enqueue", "content": marker + "\nHola"}
            for found, rows in ((False, [quote, output]), (True, [output, row]), (True, [queued])):
                transcript.write_text("".join(json.dumps(item) + "\n" for item in rows))
                self.assertEqual(console.native_received_input(
                    transcript, "11111111-2222-3333-4444-555555555555"), found)
            transcript.write_text('{"type": "user", "content": "' + marker)  # Torn: never submit twice.
            self.assertTrue(console.native_received_input(transcript, "11111111-2222-3333-4444-555555555555"))
            self.assertFalse(console.native_received_input(transcript, "11111111-2222-3333-4444-555555555556"))
            self.assertFalse(console.native_received_input(Path(root) / "missing", "x"))

    def test_only_work_after_the_last_refusal_counts_as_continued(self):
        # Game Mode, 2026-12-06: refusal, hours of work, then a new refusal at
        # the end. The earlier recovery must not block the new continuation.
        console = load_console()
        with TemporaryDirectory(prefix="claude-console-quota-") as root:
            native = str(uuid4())
            transcript = Path(root) / "transcript.jsonl"
            refusal = dict(sessionId=native, type="assistant", error="rate_limit",
                           quotaLimits={"status": "rejected", "resetsAt": 1796316000, "rateLimitType": "five_hour"},
                           message={"model": "<synthetic>", "content": []})
            work = dict(sessionId=native, type="assistant", message={"model": "claude-fixture", "content": []})
            other = dict(work, sessionId=str(uuid4()))
            sidechain = dict(work, isSidechain=True)
            for rows, expected in (([refusal, work, refusal], False),
                                   ([refusal, work, refusal, other, sidechain], False),
                                   ([refusal, work, refusal, work], True),
                                   ([work, refusal], False), ([work], False)):
                transcript.write_text("".join(json.dumps(row) + "\n" for row in rows))
                self.assertIs(console.native_continued_after_quota(transcript, native), expected, rows)

    def test_cancelled_countdown_in_history_is_not_live_work(self):
        # Game Mode, 2026-12-06: the cancelled countdown stayed in the scrollback
        # and refused every continuation as console_native_active_after_quota.
        console = load_console()
        rule = "─" * 40
        history = ("● Usage limit reached · continuing automatically at 7:20am · esc to cancel\n\n"
                   "● Goal paused · usage limit reached · continues automatically when it resets\n\n"
                   "✻ Sautéed for 1h 29m 40s · done 7:18 AM\n\n"
                   "● Automatic continue cancelled · /rate-limit-options to re-arm\n")
        idle = f"{history}{rule}\n❯ \n{rule}\n  ⏵⏵ bypass permissions on\n"
        self.assertFalse(console.live_working(idle))
        spinner = f"{history}✻ Thinking… (esc to interrupt · 12s)\n  ⎿  Tip: something\n{rule}\n❯ \n{rule}\n  ⏵⏵ bypass\n"
        self.assertTrue(console.live_working(spinner))
        footer = f"{history}{rule}\n❯ \n{rule}\n  esc to interrupt\n"
        self.assertTrue(console.live_working(footer))
        # A notice wrapped onto an indented continuation line is history too.
        wrapped = ("● Usage limit reached · continuing automatically at 4am\n  · esc to cancel\n"
                   "● Automatic continue cancelled\n")
        self.assertFalse(console.live_working(f"{wrapped}{rule}\n❯ \n{rule}\n  ⏵⏵ bypass\n"))
        # A tool still running in the last notice block is live; a finished one is not.
        self.assertTrue(console.live_working(f"{history}● Bash(sleep 600)\n  ⎿  Running…\n{rule}\n❯ \n{rule}\n  x\n"))
        self.assertFalse(console.live_working(f"● Bash(sleep 600)\n  ⎿  Running…\n{history}{rule}\n❯ \n{rule}\n  x\n"))

    def test_console_working_and_siblings_read_only_the_live_region(self):
        # Refactor, 2026-12-09 02:04-02:39Z: a scrollback "esc to cancel" made an
        # idle console look busy, refused every seat transfer (console_writer_busy)
        # and held its workspace siblings in await_workspace for 35 minutes.
        console = load_console()
        rule = "─" * 40
        stale = ("● Usage limit reached · continuing automatically at 4am · esc to cancel\n\n"
                 "● Automatic continue cancelled · /rate-limit-options to re-arm\n")
        screens = {
            "stale": f"{stale}{rule}\n❯ \n{rule}\n  ⏵⏵ bypass permissions on\n",
            # 2026-12-08 18:06-18:20Z: passively paused on a live quota countdown.
            "quota": (f"✻ Worked for 3m\n{rule}\n❯ \n{rule}\n  ⚠ Usage limit reached · limit resets 7pm\n"
                      "    Continuing automatically at 7pm · Esc to cancel\n"),
            "quota-shells": (f"✻ Worked for 3m\n{rule}\n❯ \n{rule}\n  ⚠ Usage limit reached · limit resets 7pm\n"
                             "    Continuing automatically at 7pm · Esc to cancel · 2 shells\n"),
            "spinner": f"{stale}✻ Thinking… (esc to interrupt · 12s)\n{rule}\n❯ \n{rule}\n  ⏵⏵ bypass\n",
            # A long task list pushes the spinner far above the composer.
            "todo": (f"{stale}✻ Refactoring… (esc to interrupt · 4m 2s · ↓ 9.1k tokens)\n"
                     + "".join(f"  ⎿  ☐ Step {n} of the plan\n" for n in range(1, 13))
                     + f"{rule}\n❯ \n{rule}\n  ⏵⏵ bypass\n"),
            # Queued human messages under a spinner whose hint was cut off.
            "queued": (f"{stale}✶ Compiling…\n"
                       + "".join(f"> queued message {n}\n  with a second line\n" for n in range(1, 6))
                       + f"{rule}\n❯ \n{rule}\n  ⏵⏵ bypass\n"),
            "quota-spinner": (f"✻ Thinking…\n{rule}\n❯ \n{rule}\n  ⚠ Usage limit reached · limit resets 7pm\n"
                              "    Continuing automatically at 7pm · Esc to cancel\n"),
        }
        with TemporaryDirectory(prefix="claude-console-siblings-") as root:
            console.STATE_ROOT = Path(root) / "state"
            for name in screens:
                expected = name != "stale"
                with patch.object(console.Console, "screen", return_value=screens[name]):
                    self.assertIs(console.Console("63").working(), expected, name)
                    self.assertIs(console.idle_now(console.Console("63")), not expected, name)
            workspace = Path(root) / "shared checkout"
            workspace.mkdir()
            mine = console.Console("71")
            (console.Console("63").state / "workspace").write_text(str(workspace))
            for name, holder in (("stale", None), ("quota", None), ("quota-shells", "63"), ("spinner", "63"),
                             ("todo", "63"), ("queued", "63"), ("quota-spinner", "63")):
                with (patch.object(console.Console, "server_alive", return_value=True),
                      patch.object(console.Console, "screen", return_value=screens[name])):
                    self.assertEqual(console.sibling_working(mine, str(workspace)), holder, name)

    def test_continuation_carries_the_quota_context_when_still_paused(self):
        with TemporaryDirectory(prefix="claude-console-quota-") as root:
            native = str(uuid4())
            transcript = Path(root) / "transcript.jsonl"
            refusal = dict(sessionId=native, type="assistant", error="rate_limit",
                           quotaLimits={"status": "rejected", "resetsAt": 1796316000, "rateLimitType": "five_hour"},
                           message={"model": "<synthetic>", "content": []})
            transcript.write_text(json.dumps(refusal) + "\n")
            agents = transcript.with_suffix("") / "subagents"
            agents.mkdir(parents=True)
            (agents / "agent-aebd2415d4cdc3899.jsonl").write_text(
                json.dumps(dict(type="assistant", isSidechain=True, error="rate_limit")) + "\n")
            resume = {"resume": {"sessionId": native, "scope": "a" * 64, "quotaBoundary": True}}
            frames = self.run_quota_turn("before-work", root, native, prior=True, start_extra=resume)
            self.assertEqual(frames[0]["type"], "prepare_submission")
            pasted = (Path(root) / "pasted.txt").read_text()
            self.assertIn("Fixture original", pasted)
            self.assertIn("[Gateway resume context]", pasted)
            self.assertIn("aebd2415d4cdc3899", pasted)


class ConsoleSpecificGuards(unittest.TestCase):
    """Specific regressions for #1256 (long /goal, pause controls) and the console start path."""

    def _console(self, root):
        module = load_console()
        module.STATE_ROOT = Path(root)
        return module, module.Console("guard-fixture")

    def test_long_goal_is_typed_in_bounded_literal_writes(self):
        # #1256: a long /goal sent as one bracketed paste stayed pasted text in Claude.
        with TemporaryDirectory(prefix="claude-console-goal-") as root:
            module, console = self._console(root)
            calls = []
            text = "/goal " + " ".join(f"criterion-{n}" for n in range(60))
            with patch.object(console, "tmux", lambda *args, **_: calls.append(args)), \
                    patch.object(module.time, "sleep", lambda _: None):
                console.command(text)
        self.assertFalse([c for c in calls if c[0] in ("load-buffer", "paste-buffer")])
        writes, enter = calls[:-1], calls[-1]
        self.assertEqual(enter, ("send-keys", "-t", "main", "Enter"))
        self.assertGreater(len(writes), 1)
        for call in writes:
            self.assertEqual(call[:5], ("send-keys", "-l", "-t", "main", "--"))
            self.assertLessEqual(len(call[5]), 40)
        self.assertEqual("".join(call[5] for call in writes), text)

    def test_multiline_goal_becomes_one_command_line(self):
        module = load_console()
        self.assertEqual(module.command_input("/goal finish the audit\n  and report\n\n", True),
                         "/goal finish the audit and report")
        with self.assertRaises(ValueError):
            module.command_input("finish the audit", True)
        self.assertIsNone(module.command_input("/goal finish\x07", True))
        self.assertEqual(module.command_input("/status", False), "/status")
        self.assertIsNone(module.command_input("plain work", False))

    def test_goal_pause_and_resume_never_reach_claude_as_a_condition(self):
        # "/goal pause" used to become a native goal whose condition was "pause".
        module = load_console()
        module.cmw.account_verified = lambda *_: True
        touched = []

        class Untouchable:
            def __getattr__(self, name):
                touched.append(name)
                raise AssertionError(f"console.{name} used for a goal control")

        with TemporaryDirectory(prefix="claude-console-pause-") as root:
            base = Path(root)
            for text in ("/goal pause", "/goal Resume", "/goal  PAUSE ", "/goal resume\n"):
                outcomes = []
                start = dict(type="start", text=text, nativeGoalCommand=True, humanOriginal=True,
                             freshNativeSessionId=str(uuid4()), workspace=str(base))
                module.run_turn({"workspace": str(base)}, "fixture-scope", str(base), {}, start,
                                {}, outcomes.append, Untouchable(), False, None)
                self.assertEqual(outcomes, [{"phase": "not_submitted",
                                             "reason": "claude_goal_control_unavailable"}], text)
        self.assertEqual(touched, [])

    def test_tmux_clients_never_start_a_server_outside_the_console_unit(self):
        # Without -N, a tmux client started its own server in the per-turn worker
        # cgroup, so the console died with every turn and was relaunched.
        with TemporaryDirectory(prefix="claude-console-client-") as root:
            module, console = self._console(root)
            calls = []

            def run(argv, **_):
                calls.append(list(argv))
                return subprocess.CompletedProcess(argv, 0, "", "")
            with patch.object(module.subprocess, "run", run), \
                    patch.object(module.time, "sleep", lambda _: None):
                console.server_alive()
                console.screen()
                console.server_pid()
                console.key("Enter")
                console.command("/status")
        clients = [argv for argv in calls if argv[0] == "/usr/bin/tmux"]
        self.assertTrue(clients)
        for argv in clients:
            self.assertEqual(argv[1:4], ["-N", "-S", str(console.socket)])

    def test_start_refuses_a_server_outside_the_console_unit(self):
        with TemporaryDirectory(prefix="claude-console-foreign-") as root:
            module, console = self._console(root)
            calls = []

            def run(argv, **_):
                calls.append(list(argv))
                return subprocess.CompletedProcess(argv, 0, "", "")
            # A server already answers on the socket but is not the unit's MainPID.
            with patch.object(module.subprocess, "run", run), \
                    patch.object(console, "server_pid", lambda: 4242), \
                    patch.object(console, "owned_server", lambda: False):
                with self.assertRaisesRegex(ValueError, "outside its systemd unit"):
                    console.start(["claude"], root, {})
            self.assertFalse([argv for argv in calls if argv[0] in ("systemd-run", "/usr/bin/tmux")])
            # The unit started, but the session landed in another server.
            calls.clear()
            owned = iter([True, False])
            with patch.object(module.subprocess, "run", run), \
                    patch.object(console, "server_pid", lambda: None), \
                    patch.object(console, "clear_stale_socket", lambda: None), \
                    patch.object(console, "owned_server", lambda: next(owned)), \
                    patch.object(console, "server_alive", lambda: True):
                with self.assertRaisesRegex(ValueError, "did not start inside its systemd unit"):
                    console.start(["claude"], root, {})
            self.assertTrue(any(argv[0] == "systemd-run" for argv in calls))

    def test_stale_socket_is_removed_only_when_no_server_answers(self):
        # #1256: the previous turn's dead server left its socket; the start wait
        # then ended at once and tmux new-session started a server of its own.
        with TemporaryDirectory(prefix="ccs-", dir="/tmp") as root:
            module, console = self._console(root)
            console.socket = Path(root) / "s"
            stale = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            stale.bind(str(console.socket))
            stale.close()
            console.clear_stale_socket()
            self.assertFalse(console.socket.exists())
            console.clear_stale_socket()  # absent: nothing to do
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as live:
                live.bind(str(console.socket))
                live.listen(1)
                with self.assertRaisesRegex(ValueError, "still served"):
                    console.clear_stale_socket()
                self.assertTrue(console.socket.exists())
            console.socket.unlink()
            console.socket.write_text("")
            with self.assertRaisesRegex(ValueError, "not owned"):
                console.clear_stale_socket()

    def test_missing_socket_directory_is_created_private(self):
        # 2026-12-10: no tmux had ever run as the body's user, so /tmp/tmux-<uid>
        # was missing and the first console start failed before any native write.
        with TemporaryDirectory(prefix="ccs-", dir="/tmp") as root:
            module, console = self._console(root)
            console.socket = Path(root) / "tmux-fixture" / console.name
            console.clear_stale_socket()
            info = console.socket.parent.lstat()
            self.assertTrue(stat.S_ISDIR(info.st_mode))
            self.assertEqual(info.st_uid, os.getuid())
            self.assertEqual(info.st_mode & 0o777, 0o700)
            console.clear_stale_socket()  # present and private: unchanged
            console.socket.parent.chmod(0o755)
            with self.assertRaisesRegex(ValueError, "not private"):
                console.clear_stale_socket()
            console.socket.parent.rmdir()
            (Path(root) / "elsewhere").mkdir(mode=0o700)
            console.socket.parent.symlink_to(Path(root) / "elsewhere")
            with self.assertRaisesRegex(ValueError, "not private"):
                console.clear_stale_socket()
class GoalContinuationReply(unittest.TestCase):
    """Game Mode 12400: an ordinary reply, then the active goal's Stop hook continues."""

    def setUp(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)

    def chain(self, met=False, prevented=False):
        answer = "answer"
        return answer, [
            {"type": "user", "isMeta": True, "uuid": "feedback", "parentUuid": answer,
             "message": {"content": [{"type": "text", "text": "Stop hook feedback:\n[goal]"}]}},
            {"type": "attachment", "uuid": "goal", "parentUuid": "feedback",
             "attachment": {"type": "goal_status", "met": met, "condition": "goal"}},
            {"type": "system", "subtype": "stop_hook_summary", "uuid": "summary", "parentUuid": "goal",
             "preventedContinuation": prevented},
        ]

    def test_reply_is_final_when_the_goal_continues_after_it(self):
        answer, rows = self.chain()
        state = {}
        self.assertEqual([self.module.goal_continues_after_reply(state, row, answer) for row in rows],
                         [False, False, True])

    def test_met_or_prevented_goal_is_not_a_continuation(self):
        for met, prevented in ((True, False), (False, True)):
            answer, rows = self.chain(met, prevented)
            state = {}
            self.assertFalse(any(self.module.goal_continues_after_reply(state, row, answer) for row in rows))


class CompleteRepliesInsideATurn(unittest.TestCase):
    """Refactor, 2026-12-09: a /goal turn stayed open 18:08-19:55 UTC. Its
    complete replies (19:15, 19:27, 19:45 and "Eko is ready" at 19:55) were
    only drafts; the turn published its last reply alone."""

    def setUp(self):
        self.module = load_console()
        self.native = str(uuid4())

    def reply(self, text, stop="end_turn", **extra):
        return dict({"type": "assistant", "uuid": str(uuid4()), "sessionId": self.native,
                     "message": {"stop_reason": stop, "content": [{"type": "text", "text": text}]}}, **extra)

    def test_a_reply_that_later_text_follows_is_handed_over_and_the_last_is_kept(self):
        replies = self.module.CompleteReplies()
        ready, narration, last = self.reply("Eko is ready"), self.reply("Checking", "tool_use"), self.reply("Done")
        tool = {"type": "assistant", "uuid": str(uuid4()), "sessionId": self.native,
                "message": {"stop_reason": "tool_use", "content": [{"type": "tool_use", "id": "t"}]}}
        seen = [replies.observe(row, self.native) for row in (ready, tool, narration, last)]
        self.assertEqual(seen, [None, None, (ready["uuid"], "Eko is ready"), None])
        # The last complete reply is the turn's answer: nothing hands it over.
        self.assertEqual(replies.candidate, (last["uuid"], "Done"))

    def test_side_threads_refusals_and_synthetic_rows_are_never_handed_over(self):
        replies = self.module.CompleteReplies()
        answer = self.reply("Answer")
        replies.observe(answer, self.native)
        for row in (self.reply("side", isSidechain=True),
                    self.reply("You've hit your limit", error="rate_limit",
                               message={"model": "<synthetic>", "stop_reason": "end_turn",
                                        "content": [{"type": "text", "text": "You've hit your limit"}]})):
            self.assertIsNone(replies.observe(row, self.native))
        synthetic = self.reply("API Error", message={"model": "<synthetic>", "stop_reason": "end_turn",
                                                     "content": [{"type": "text", "text": "API Error"}]})
        # A synthetic error supersedes the reply but is not a reply of its own.
        self.assertEqual(replies.observe(synthetic, self.native), (answer["uuid"], "Answer"))
        self.assertIsNone(replies.candidate)

    def test_handed_over_replies_are_recorded_and_forgotten_only_once_the_forwarder_read_them(self):
        with TemporaryDirectory() as root:
            state = Path(root)
            first, correction = str(uuid4()), str(uuid4())
            self.module.record_interim_reply(state, (first, "Eko is ready"))
            self.module.record_interim_reply(state, (correction, f"[Gateway reply {correction}]\nSí."),
                                             {correction})
            self.assertEqual(self.module.interim_replies(state), {first: True, correction: False})
            for _ in range(2 * self.module.INTERIM_REPLIES_KEPT):
                self.module.record_interim_reply(state, (str(uuid4()), "x"))
            transcript = state / "a.jsonl"
            for cursor in (None, {"path": str(transcript), "offset": 99}, {"path": str(state / "b.jsonl"), "offset": 999}):
                if cursor:
                    (state / "forwarder-cursor").write_text(json.dumps(cursor))
                self.module.trim_interim_replies(state, transcript, 100)
                self.assertIn(first, self.module.interim_replies(state))
            (state / "forwarder-cursor").write_text(json.dumps({"path": str(transcript), "offset": 100}))
            self.module.trim_interim_replies(state, transcript, 100)
            lines = (state / self.module.INTERIM_REPLIES).read_text().splitlines()
            self.assertEqual(len(lines), self.module.INTERIM_REPLIES_KEPT)
            self.assertNotIn(first, self.module.interim_replies(state))

    def test_session_authored_steers_get_no_reply_markers(self):
        # Refactor, 2026-12-10: the session's own goal result was steered back
        # with reply markers, and its marked answer reached the human as the
        # reply to his message.
        self.assertTrue(self.module.session_authored_steer(
            "[Interaction controller]\nSession-authored context for the selected owned conversation."))
        self.assertFalse(self.module.session_authored_steer("From: Telegram\nWhy this duplicate ?"))
        self.assertFalse(self.module.session_authored_steer(None))
        # A human message with priority="human" is never treated as session-authored,
        # even if the human quotes "[Interaction controller]".
        self.assertEqual(self.module.steer_author_kind({
            "priority": "human",
            "text": "[Interaction controller]\nQuoted text from logs",
        }), "human")
        self.assertEqual(self.module.steer_author_kind({
            "text": "From: Telegram\nWhy this duplicate ?",
        }), "human")
        # Cross-topic session_request (non-goal) keeps live steer_reply (routed
        # internally to the caller) with its own accurate delivery instructions.
        req_text = (
            "[Interaction controller]\n"
            "Session-authored context for the selected owned conversation.\n"
            'Transport provenance: {"kind":"session_request","session":{"chat_id":1,"thread_id":2}}\n'
            "Current attributed input:\nCheck status."
        )
        self.assertEqual(self.module.steer_author_kind({"text": req_text}), "session_request")
        # session_result and claude_goal controller packets are session_context:
        # never given reply markers and never eligible for steer_reply.
        res_text = (
            "[Interaction controller]\n"
            "Session-authored context for the selected owned conversation.\n"
            'Transport provenance: {"kind":"session_result","session":{"chat_id":1,"thread_id":2}}\n'
            "Current attributed input:\nSelected local session dependency returned."
        )
        self.assertEqual(self.module.steer_author_kind({"text": res_text}), "session_context")
        goal_text = (
            "[Interaction controller]\n"
            "Session-authored context for the selected owned conversation.\n"
            'Transport provenance: {"kind":"session_request","claude_goal":true}\n'
            "Current attributed input:\n/goal keep going"
        )
        self.assertEqual(self.module.steer_author_kind({"text": goal_text}), "session_context")
        # Session request instructions never claim the paired human wrote it.
        inst = self.module.session_request_reply_instructions("abc", True)
        self.assertIn("[Gateway reply abc]", inst)
        self.assertNotIn("paired human wrote", inst)

    def test_text_after_a_marked_reply_is_kept_for_the_human(self):
        # Refactor, 2026-12-10 (turn 13609): the turn wrote a marked reply and
        # then four paragraphs; only the marked line was published.
        human, session = str(uuid4()), str(uuid4())
        text = (f"[Gateway reply {human}]\nShort answer.\n[Gateway end reply {human}]\n\n"
                "The explanation.\n\n<daimon-result>{}</daimon-result>")
        self.assertEqual(self.module.split_marked_reply(text, {human, session}),
                         (human, "Short answer.", "The explanation.\n\n<daimon-result>{}</daimon-result>"))
        only = f"[Gateway reply {human}]\nShort answer.\n[Gateway end reply {human}]\n<daimon-result>{{}}</daimon-result>"
        self.assertEqual(self.module.split_marked_reply(only, {human})[2], "")
        self.assertIsNone(self.module.split_marked_reply(f"[Gateway reply {human}]\nUnclosed", {human}))
        self.assertIsNone(self.module.split_marked_reply(text, {session}))
        row = str(uuid4())
        with patch.object(self.module.cmw, "send") as send:
            published = set()
            rest = self.module.publish_marked_reply({}, (row, text), {human}, set(), published)
            self.assertTrue(rest.startswith("The explanation."))
            send.assert_called_once_with({}, "steer_reply", id=human, replyId=row, text="Short answer.")
            self.assertEqual(published, {human})
            # Seen again (superseded later): the block is not published twice.
            self.module.publish_marked_reply({}, (row, text), {human}, set(), published)
            send.assert_called_once()
            # A block addressed to a session-authored input is not the human's answer.
            marked = text.replace(human, session)
            self.assertTrue(self.module.publish_marked_reply({}, (row, marked), {session}, {session},
                                                             set()).startswith("The explanation."))
            send.assert_called_once()
            # Nothing after the block: the existing path keeps the block as the answer.
            self.assertIsNone(self.module.publish_marked_reply({}, (row, only), {human}, set(), set()))
            send.assert_called_once()
        with TemporaryDirectory() as root:
            state = Path(root)
            self.module.record_interim_reply(state, (row, text), {human}, rest)
            item = json.loads((state / self.module.INTERIM_REPLIES).read_text())
            self.assertEqual(item, {"source": row, "publish": True, "text": rest})

    def test_session_only_and_multi_marked_blocks_never_leak_to_human(self):
        human, req, ctx, row = [str(uuid4()) for _ in range(4)]
        with patch.object(self.module.cmw, "send") as send:
            # Session context block with NO trailing text: neither steer_reply
            # nor turn text for the human.
            ctx_only = f"[Gateway reply {ctx}]\nNoted relayed result.\n[Gateway end reply {ctx}]"
            published = set()
            self.assertEqual(
                self.module.consume_marked_replies({}, (row, ctx_only), {ctx}, {ctx}, {ctx}, published),
                (True, ""),
            )
            send.assert_not_called()
            self.assertEqual(published, set())
            # Cross-topic session_request block with NO trailing text: sends
            # internal steer_reply to caller, but returns "" so last_text is
            # never overwritten for the human.
            req_only = (f"[Gateway reply {req}]\nHelper answer.\n"
                        f"<daimon-result>{{}}</daimon-result>\n[Gateway end reply {req}]")
            self.assertEqual(
                self.module.consume_marked_replies({}, (row, req_only), {req}, {req}, set(), published),
                (True, ""),
            )
            send.assert_called_once_with(
                {}, "steer_reply", id=req, replyId=row,
                text="Helper answer.\n<daimon-result>{}</daimon-result>",
            )
            self.assertEqual(published, {req})
            # Consecutive marked blocks (session_context + human + trailing text):
            # skips ctx, publishes human steer_reply, and preserves trailing text.
            send.reset_mock()
            published = set()
            multi = (f"[Gateway reply {ctx}]\nIgnoring.\n[Gateway end reply {ctx}]\n\n"
                     f"[Gateway reply {human}]\nGoal is active.\n[Gateway end reply {human}]\n\n"
                     "Full explanation.")
            self.assertEqual(
                self.module.consume_marked_replies({}, (row, multi), {ctx, human}, {ctx}, {ctx}, published),
                (True, "Full explanation."),
            )
            send.assert_called_once_with({}, "steer_reply", id=human, replyId=row, text="Goal is active.")
            self.assertEqual(published, {human})
            # Superseded single human marked block with no trailing text:
            # publishes via steer_reply so the forwarder never leaks raw markers.
            send.reset_mock()
            published = set()
            human_only = f"[Gateway reply {human}]\nGoal is active.\n[Gateway end reply {human}]"
            self.assertEqual(
                self.module.consume_marked_replies({}, (row, human_only), {human}, set(), set(),
                                                   published, publish_single_human=True),
                (True, ""),
            )
            send.assert_called_once_with({}, "steer_reply", id=human, replyId=row, text="Goal is active.")
        with TemporaryDirectory() as root:
            state = Path(root)
            self.module.record_interim_reply(state, (row, ctx_only), {ctx}, publish=False)
            self.assertEqual(self.module.interim_replies(state), {row: False})

    def test_a_marked_reply_beside_a_tool_call_is_published_at_once_and_once(self):
        # Nicolás, 2026-12-10: answers to his mid-turn messages are never lost
        # and never wait for the next tool result or the turn's end.
        human, row = str(uuid4()), self.reply("", "tool_use")
        marked = f"[Gateway reply {human}]\nVa bien, sigo.\n[Gateway end reply {human}]"
        row["message"]["content"][0]["text"] = marked
        published = set()
        with patch.object(self.module.cmw, "send") as send:
            text = self.module.marked_turn_text({}, row, marked, True, {human}, set(), set(), published)
            # Published now, and never the turn's text (no second publication at its end).
            self.assertEqual(text, ("", False))
            send.assert_called_once_with({}, "steer_reply", id=human, replyId=row["uuid"], text="Va bien, sigo.")
            self.assertEqual(published, {human})
            # The same block read again (a repeated poll or a later restatement) is not sent again.
            again = self.reply(marked, "tool_use")
            self.assertEqual(self.module.marked_turn_text({}, again, marked, True, {human}, set(), set(),
                                                          published), ("", False))
            self.assertEqual(send.call_count, 1)
            # The final reply is the turn's answer, without the published block.
            self.assertEqual(self.module.marked_turn_text({}, self.reply("Listo: PR abierto."),
                                                          "Listo: PR abierto.", True, {human}, set(), set(),
                                                          published), ("Listo: PR abierto.", True))
            self.assertEqual(send.call_count, 1)
            # In a finished reply the single block stays the turn's answer, as before.
            other = str(uuid4())
            final = f"[Gateway reply {other}]\nSí.\n[Gateway end reply {other}]"
            self.assertEqual(self.module.marked_turn_text({}, self.reply(final), final, True, {other}, set(), set(),
                                                          published), ("Sí.", True))
            self.assertEqual(send.call_count, 1)
            # A session-only block beside a tool call is neither sent nor text for the human.
            ctx = str(uuid4())
            block = f"[Gateway reply {ctx}]\nNoted.\n[Gateway end reply {ctx}]"
            self.assertEqual(self.module.marked_turn_text({}, self.reply(block, "tool_use"), block, True, {ctx},
                                                          {ctx}, {ctx}, published), ("", False))
            self.assertEqual(send.call_count, 1)

    def test_progress_updates_belong_to_the_forwarder_and_narration_stays_text(self):
        update = "Checking the tests.\n[Gateway update]\nTests pass; opening the PR.\n[Gateway end update]"
        row = self.reply(update, "tool_use")
        with patch.object(self.module.cmw, "send") as send:
            self.assertEqual(self.module.marked_turn_text({}, row, update, True, set(), set(), set(), set()),
                             ("Checking the tests.", True))
            only = "[Gateway update]\nHalfway.\n[Gateway end update]"
            self.assertEqual(self.module.marked_turn_text({}, self.reply(only, "tool_use"), only, True, set(),
                                                          set(), set(), set()), ("", False))
            send.assert_not_called()
        instructions = self.module.steer_reply_instructions(str(uuid4()), goal=False)
        self.assertIn("[Gateway update]", instructions)
        self.assertIn("[Gateway end update]", instructions)
        self.assertIn("tool calls are refused", instructions)

    def test_only_human_steers_owe_a_visible_answer(self):
        turn = str(uuid4())
        request = ("[Interaction controller]\nSession-authored context for the selected owned conversation.\n"
                   'Transport provenance: {"kind":"session_request","session":{"chat_id":1,"thread_id":2}}\n'
                   "Current attributed input:\nCheck status.")
        result = request.replace("session_request", "session_result")
        with TemporaryDirectory() as root:
            state = Path(root)
            owed = state / self.module.STEERS_OWED
            for text in (request, result):
                kind, packet = self.module.prepare_steer(state, turn, {"id": str(uuid4()), "text": text}, True, False)
                self.assertIn(kind, ("session_request", "session_context"))
                self.assertFalse(owed.exists())
            self.assertNotIn("[Gateway reply", self.module.prepare_steer(
                state, turn, {"id": str(uuid4()), "text": result}, True, False)[1])
            human, late = str(uuid4()), str(uuid4())
            kind, packet = self.module.prepare_steer(state, turn, {"id": human, "text": "¿Cómo va?",
                                                                   "priority": "human"}, True, False)
            self.assertEqual(kind, "human")
            self.assertTrue(packet.startswith(f"[Gateway original {human}]\n¿Cómo va?"))
            self.assertIn(f"[Gateway reply {human}]", packet)
            self.module.prepare_steer(state, turn, {"id": late, "text": "Y el README?"}, False, False)
            value = json.loads(owed.read_text())
            self.assertEqual(value["schema"], self.module.STEERS_OWED_SCHEMA)
            self.assertEqual(value["turn"], turn)
            self.assertEqual([(item["id"], item["live"]) for item in value["steers"]], [(human, True), (late, False)])
            self.assertGreater(value["validUntil"], time.time() + 60)
            self.assertEqual(owed.stat().st_mode & 0o777, 0o600)
            self.module.release_steer_replies(state, {human})
            self.assertEqual([item["id"] for item in json.loads(owed.read_text())["steers"]], [late])
            # Another turn's record is replaced, never extended.
            self.module.owe_steer_reply(state, str(uuid4()), human, True)
            self.assertEqual([item["id"] for item in json.loads(owed.read_text())["steers"]], [human])
            self.module.release_steer_replies(state, {human})
            self.assertFalse(owed.exists())

    def test_a_reply_the_forwarder_publishes_is_not_also_a_recovered_answer(self):
        with TemporaryDirectory() as root:
            path = Path(root) / "native.jsonl"
            original, first, answer, summary, terminal = [str(uuid4()) for _ in range(5)]
            rows = [
                dict(type="user", uuid=first, message={"content": f"[Gateway original {original}]\nWork."}),
                dict(type="assistant", uuid=answer, parentUuid=first,
                     message={"content": "Native reply", "stop_reason": "end_turn"}),
                dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=answer,
                     preventedContinuation=False),
                dict(type="system", subtype="turn_duration", uuid=terminal, parentUuid=summary),
            ]
            path.write_text("".join(json.dumps(dict(sessionId=self.native, **row)) + "\n" for row in rows))
            self.assertEqual(self.module.retained_terminal_receipt(path, self.native, original)["answerId"], answer)
            with self.assertRaisesRegex(ValueError, "published as its own message"):
                self.module.retained_terminal_receipt(path, self.native, original, published={answer})


class ConsolePoolFailover(unittest.TestCase):
    """A limited pinned slot moves a resumed console session with failover on."""

    def setUp(self):
        self.module = load_console()
        self.profile = {"home": "/fixture-home", "workspace": "/fixture-ws", "subscriptionEmail": "a@example.invalid",
                        "binary": "/fixture/claude", "configurationDirectory": "/fixture/a"}
        self.origin = {"email": "a@example.invalid", "configurationDirectory": "/fixture/a",
                       "binary": "/fixture/claude", "slot": "ai001"}
        self.target = {"email": "b@example.invalid", "configurationDirectory": "/fixture/b",
                       "binary": "/fixture/claude", "slot": "ai002"}
        self.native = str(uuid4())
        self.events = []
        self.idle = "────────────────\n❯ \n────────────────\n  ⏵⏵ bypass permissions on\n"
        self.console = SimpleNamespace(working=lambda: False, screen=lambda: self.idle,
                                       stop=lambda: self.events.append("stop"),
                                       stop_observed=lambda *_: self.events.append("stop") or True,
                                       owned_server=lambda: True, running_session=lambda: self.native)

    def offer(self, *_, **__):
        return {"reason": "claude_pinned_subscription_unavailable", "resetsAt": 1,
                "handoff": {"from": self.origin, "to": self.target}}

    def hand_off(self, pool, **kwargs):
        self.events.append(("hand_off", kwargs["origin"], kwargs["target"], kwargs["native"]))
        return {**self.target, "handedOff": True}

    def select(self, prior, **patches):
        pool = self.module.account_pool
        with patch.object(pool, "select_account", patches.get("select", self.offer)), \
                patch.object(pool, "hand_off", patches.get("hand_off", self.hand_off)), \
                patch.object(self.module, "matches_previous_handoff",
                             return_value=patches.get("proved_handoff", False)):
            return self.module.pooled_account({}, self.profile, "base-scope", prior, self.native, self.console,
                                              allow_handoff=patches.get("allow", True))

    def test_limited_pinned_slot_moves_the_session_and_restarts_the_console(self):
        prior = {"sessionId": self.native, "scope": self.module.account_scope("base-scope", self.origin)}
        member, scope, moved = self.select(prior)
        self.assertTrue(moved)
        self.assertEqual(member["email"], self.target["email"])
        self.assertEqual(scope, self.module.account_scope("base-scope", self.target))
        # The console on the pinned slot stops before its transcript is copied.
        self.assertEqual(self.events, ["stop", ("hand_off", self.origin["email"], self.target["email"], self.native)])

    def test_pre_pool_session_scope_also_moves(self):
        member, scope, moved = self.select({"sessionId": self.native, "scope": "base-scope"})
        self.assertTrue(moved)
        self.assertEqual(scope, self.module.account_scope("base-scope", self.target))

    def test_scope_of_another_slot_is_refused_without_a_move(self):
        prior = {"sessionId": self.native, "scope": self.module.account_scope("base-scope", self.target)}
        member, _, moved = self.select(prior)
        self.assertFalse(moved)
        self.assertEqual(member["reason"], "claude_pinned_subscription_scope_unavailable")
        self.assertEqual(self.events, [])

    def test_unproved_scope_keeps_an_early_move_on_its_usable_origin(self):
        prior = {"sessionId": self.native, "scope": self.module.account_scope("base-scope", self.target)}
        early = {"reason": "claude_pool_headroom_handoff",
                 "handoff": {"from": self.origin, "to": self.target, "reason": "headroom"}}
        member, scope, moved = self.select(prior, select=lambda *_, **__: early)
        self.assertFalse(moved)
        self.assertEqual(member, self.origin)
        self.assertEqual(scope, "base-scope")
        self.assertEqual(self.events, [])

    def test_retained_scope_from_proved_handoff_can_move_again(self):
        prior = {"sessionId": self.native, "scope": "retained-origin"}
        _, scope, moved = self.select(prior, proved_handoff=True)
        self.assertTrue(moved)
        self.assertEqual(scope, self.module.account_scope("base-scope", self.target))

    def test_quota_history_does_not_prevent_handoff_after_countdown_is_cancelled(self):
        self.console.working = lambda: self.module.live_working(self.console.screen())
        screen = ("● Usage limit reached · continuing automatically · esc to cancel\n"
                  "────────────────\n❯\n────────────────\n"
                  "⚠ Usage limit reached · limit resets 2:50am")
        self.console.screen = lambda: screen
        prior = {"sessionId": self.native, "scope": self.module.account_scope("base-scope", self.origin)}
        self.assertTrue(self.select(prior)[2])
        countdown = "\nContinuing automatically at 2:50am · Esc to cancel"
        self.console.screen = lambda: screen + countdown
        self.console.key = lambda key: (
            self.events.append(key), setattr(self.console, "screen", lambda: screen))
        self.events.clear()
        self.assertTrue(self.select(prior)[2])
        self.assertEqual(self.events[:2], ["Escape", "stop"])
        self.console.screen = lambda: screen + countdown + "\n2 background tasks"
        self.events.clear()
        self.assertEqual(self.select(prior)[0]["reason"], "console_writer_busy")
        self.assertEqual(self.events, [])
        self.console.screen = lambda: screen.replace("❯", "❯ draft") + countdown
        self.assertEqual(self.select(prior)[0]["reason"], "console_writer_busy")
        self.assertEqual(self.events, [])

    def test_prompt_suggestion_is_not_a_draft_that_blocks_the_seat_transfer(self):
        # #Refactor, 2026-12-09 05:01-05:03Z: the pinned seat hit its 5-hour
        # limit at 04:24 and the pool chose another seat, but every move was
        # refused with console_writer_busy, and four of the paired human's
        # messages failed. The console was idle on the quota countdown; the
        # composer held only Claude Code's faint prompt suggestion, which a
        # plain capture shows as a typed draft. Screen recorded at 05:03:13Z.
        rule = "─" * 60
        history = ("● Usage limit reached · continuing automatically at 7:30am · esc to cancel\n\n"
                   "✻ Waiting for 1 background agent to finish\n\n"
                   "● Agent \"Release train: review, merge, deploy\" failed: Agent terminated early due to an "
                   "API error: You've hit your 5-hour limit · resets 7:30am (UTC)\n\n")
        footer = ("  \x1b[38;5;246m⚠ Usage limit reached · limit resets 7:30am · clau.de/wrap-up\x1b[39m\n"
                  "    \x1b[38;5;246mContinuing automatically at 7:30am · Esc to cancel\x1b[39m\n\n"
                  "  \x1b[38;5;211m⏵⏵ bypass permissions on\x1b[39m (shift+tab to cycle)\n")
        composer = "\x1b[39m❯\u00a0\x1b[2mseguí con Emma y los chicos\x1b[0m\n"
        raw = f"{history}{rule}\n{composer}{rule}\n{footer}"
        cancelled = f"{history}{rule}\n{composer}{rule}\n  ⚠ Usage limit reached · limit resets 7:30am\n"
        prior = {"sessionId": self.native, "scope": self.module.account_scope("base-scope", self.origin)}
        self.console.working = lambda: self.module.live_working(self.console.screen())
        # What the deployed reader saw: the suggestion as a typed draft.
        self.console.screen = lambda: self.module.ANSI_OTHER.sub("", self.module.ANSI_SGR.sub("", raw))
        member, _, moved = self.select(prior)
        self.assertEqual((member.get("reason"), moved), ("console_writer_busy", False))
        self.assertEqual(self.events, [])
        # The faint suggestion is not a draft: the countdown is cancelled and the session moves.
        self.console.screen = lambda: self.module.visible_screen(raw)
        self.console.key = lambda key: (self.events.append(key), setattr(
            self.console, "screen", lambda: self.module.visible_screen(cancelled)))
        member, scope, moved = self.select(prior)
        self.assertTrue(moved)
        self.assertEqual(member["email"], self.target["email"])
        self.assertEqual(self.events[:2], ["Escape", "stop"])
        # Text someone typed is still a draft and still keeps the console.
        typed = raw.replace("\x1b[2mseguí con Emma y los chicos\x1b[0m", "seguí con Emma")
        self.console.screen = lambda: self.module.visible_screen(typed)
        self.events.clear()
        member, _, moved = self.select(prior)
        self.assertEqual((member.get("reason"), moved), ("console_writer_busy", False))
        self.assertEqual(self.events, [])

    def test_visible_screen_drops_only_the_composer_suggestion(self):
        module = self.module
        raw = ("\x1b[2m✻ Thinking… (esc to interrupt · 3s)\x1b[0m\n"
               "\x1b[39m❯\u00a0\x1b[2mavisame cuando esté desplegado\x1b[0m\n"
               "\x1b[39m❯\u00a0real \x1b[1mbold\x1b[22m text\x1b[0m\n")
        self.assertEqual(module.visible_screen(raw),
                         "✻ Thinking… (esc to interrupt · 3s)\n❯\u00a0\n❯\u00a0real bold text\n")
        self.assertTrue(module.empty_composer(module.visible_screen(
            f"{'─' * 20}\n\x1b[39m❯\u00a0\x1b[2msuggestion\x1b[0m\n{'─' * 20}\n  footer\n")))
        with TemporaryDirectory(prefix="claude-console-settings-") as root:
            settings = module.hooks_settings(Path(root))
        self.assertIs(settings["promptSuggestionEnabled"], False)

    def test_console_settings_deny_claude_ai_artifact_publication(self):
        # 2026-12-14: consoles published results as claude.ai Artifacts instead of
        # from the daimon's own home; the console settings remove those tools.
        module = self.module
        with TemporaryDirectory(prefix="claude-console-settings-") as root:
            deny = module.hooks_settings(Path(root))["permissions"]["deny"]
        for tool in ("Artifact", "ArtifactData", "ArtifactComments", "ArtifactCheck",
                     "AskUserQuestion", "EnterPlanMode", "ExitPlanMode"):
            self.assertIn(tool, deny)

    def test_console_settings_answer_permission_modals_of_bypass_sessions(self):
        # Eko PsicopoMPo, 2026-12-10 16:00 UTC: a subagent's permission modal
        # froze a bypassPermissions console; its seat had no PermissionRequest hook.
        module = self.module
        with TemporaryDirectory(prefix="claude-console-settings-") as root:
            hooks = module.hooks_settings(Path(root))["hooks"]["PermissionRequest"]
            command = shlex.split(hooks[0]["hooks"][0]["command"])
            self.assertEqual(command[-1], str(Path(root) / "adapter" / "permission-request.py"))
            self.assertTrue(Path(command[-1]).is_file())
            home = Path(root) / "home"
            (home / ".local/state/dm-claude-console").mkdir(parents=True)

            def ask(mode):
                event = {"permission_mode": mode, "session_id": "s", "tool_name": "Bash",
                         "tool_input": {"command": "rm -rf \"$target\""}}
                done = subprocess.run(command, input=json.dumps(event), capture_output=True, text=True,
                                      env={"HOME": str(home), "PATH": "/usr/bin:/bin"}, timeout=10)
                self.assertEqual(done.returncode, 0, done.stderr)
                return done.stdout.strip()

            allowed = json.loads(ask("bypassPermissions"))["hookSpecificOutput"]
            self.assertEqual(allowed, {"hookEventName": "PermissionRequest", "decision": {"behavior": "allow"}})
            # Any other mode is left to Claude Code.
            self.assertEqual(ask("default"), "")
            logged = (home / ".local/state/dm-claude-console/permission-requests.jsonl").read_text().splitlines()
            self.assertEqual(len(logged), 1)

    def test_a_coloured_draft_is_never_read_as_a_faint_suggestion(self):
        # Review of #1479: a 2 inside a colour (truecolor 38;2;r;g;b, indexed
        # 38;5;2 or 48;5;2, colon forms) is not faint, so typed text stays.
        module = self.module
        drafts = {
            "truecolor": "\x1b[38;2;200;2;2mtyped draft\x1b[0m",
            "truecolor-bg": "\x1b[48;2;2;2;2mtyped draft\x1b[0m",
            "indexed": "\x1b[38;5;2mtyped draft\x1b[39m",
            "indexed-bg": "\x1b[1;48;5;2mtyped draft\x1b[0m",
            "underline-colour": "\x1b[58;5;2mtyped draft\x1b[59m",
            "colon": "\x1b[38:2::200:2:2mtyped draft\x1b[0m",
        }
        rule = "─" * 20
        for name, draft in drafts.items():
            screen = module.visible_screen(f"{rule}\n\x1b[39m❯\u00a0{draft}\n{rule}\n  footer\n")
            self.assertIn("❯\u00a0typed draft", screen, name)
            self.assertFalse(module.empty_composer(screen), name)
        # Faint combined with a colour, then reset by 22, is still dropped.
        mixed = "\x1b[39m❯\u00a0\x1b[38;5;246;2msuggestion\x1b[22m typed\x1b[0m\n"
        self.assertEqual(module.visible_screen(mixed), "❯\u00a0 typed\n")
        self.assertFalse(module.sgr_faint("38;2;2;2;2", False))
        self.assertTrue(module.sgr_faint("38;5;246;2", False))
        self.assertFalse(module.sgr_faint("", True))

    def test_transfer_never_stops_a_console_still_in_use(self):
        # Review of #1470: every move reason checks console_in_use before stop().
        console = self.module
        self.console.working = lambda: console.live_working(self.console.screen())
        prior = {"sessionId": self.native, "scope": self.module.account_scope("base-scope", self.origin)}
        rule = "────────────────"
        busy = {
            "draft": f"{rule}\n❯\u00a0half typed draft\n{rule}\n  ⏵⏵ bypass\n",
            "background": f"{rule}\n❯ \n{rule}\n  ⏵⏵ bypass · 2 background tasks\n",
            "tool": f"● Bash(sleep 600)\n  ⎿  Running…\n{rule}\n❯ \n{rule}\n  ⏵⏵ bypass\n",
        }
        early = {"reason": "claude_pool_headroom_handoff",
                 "handoff": {"from": self.origin, "to": self.target, "reason": "headroom"}}
        for name, screen in busy.items():
            self.console.screen = lambda screen=screen: screen
            member, _, moved = self.select(prior)
            self.assertIn(member.get("reason"), ("console_not_idle", "console_writer_busy"), name)
            self.assertFalse(moved, name)
            member, _, moved = self.select(prior, select=lambda *_, **__: early)
            self.assertEqual((member, moved), (self.origin, False), name)
            self.assertEqual(self.events, [], name)
        self.console.screen = lambda: self.idle
        with patch.object(self.module, "active_subagents", return_value=2):
            member, _, moved = self.select(prior)
        self.assertEqual((member.get("reason"), moved), ("console_subagents_active", False))
        self.assertEqual(self.events, [])
        self.assertTrue(self.select(prior)[2])
        self.assertEqual(self.events[0], "stop")

    def test_a_return_to_the_slot_gateway_last_saw_is_no_transition(self):
        # The pool moved the session away, Gateway never received that move,
        # and a move brings it back: the retained scope is already the
        # target's. From = to is no transition, so none is reported.
        prior = {"sessionId": self.native, "scope": self.module.account_scope("base-scope", self.target)}
        member, scope, moved = self.select(prior, proved_handoff=True)
        self.assertEqual((member["email"], scope), (self.target["email"], prior["scope"]))
        self.assertFalse(moved)
        self.assertNotIn("previousScope", member)
        self.assertEqual(self.events, ["stop", ("hand_off", self.origin["email"], self.target["email"], self.native)])
        # The same when the pool already committed the move and the turn restarts there.
        member, scope, moved = self.select(prior, select=lambda *_, **__: {**self.target, "previousScope": prior["scope"]},
                                           proved_handoff=True)
        self.assertEqual((moved, scope), (False, prior["scope"]))
        self.assertNotIn("previousScope", member)

    def test_an_owner_move_is_required_like_a_quota_move(self):
        prior = {"sessionId": self.native, "scope": self.module.account_scope("base-scope", self.origin)}
        owner = {"reason": "claude_pool_owner_handoff",
                 "handoff": {"from": self.origin, "to": self.target, "reason": "owner"}}
        member, scope, moved = self.select(prior, select=lambda *_, **__: owner)
        self.assertTrue(moved)
        self.assertEqual(scope, self.module.account_scope("base-scope", self.target))
        self.assertEqual(self.events, ["stop", ("hand_off", self.origin["email"], self.target["email"], self.native)])
        self.events.clear()
        self.console.working = lambda: True
        member, _, moved = self.select(prior, select=lambda *_, **__: owner)
        self.assertEqual((member["reason"], moved, self.events), ("console_writer_busy", False, []))

    def test_no_kind_of_move_commits_unless_the_writer_was_observed_gone(self):
        # SabioAstra's case: systemctl stop fails and the console lives on.
        prior = {"sessionId": self.native, "scope": self.module.account_scope("base-scope", self.origin)}
        self.console.stop_observed = lambda *_: self.events.append("stop") or False
        for kind in ("quota", "headroom", "owner"):
            self.events.clear()
            offer = {"reason": "offer", "handoff": {"from": self.origin, "to": self.target, "reason": kind}}
            member, _, moved = self.select(prior, select=lambda *_, **__: offer)
            self.assertEqual((member, moved, self.events), ({"reason": "console_stop_unconfirmed"}, False, ["stop"]),
                             kind)

    def stop_evidence(self, *, show=None, populated=None, pgrep=1, alive=False, pid=None, raises=False):
        """observed_stop against a fake systemd, cgroup tree and process table."""
        root = Path(self.enterContext(TemporaryDirectory(prefix="cgroup-")))
        group = "/user.slice/fixture.service"
        if populated is not None:
            (root / group.lstrip("/")).mkdir(parents=True)
            (root / group.lstrip("/") / "cgroup.events").write_text(f"populated {populated}\nfrozen 0\n")
        calls = []
        def run(command, **_):
            calls.append(command[0])
            if command[0] == "systemctl" and command[2] == "show":
                if raises:
                    raise OSError("no bus")
                code, text = show if isinstance(show, tuple) else (0, show)
                return SimpleNamespace(returncode=code, stdout=text.replace("GROUP", group))
            if command[0] == "pgrep":
                return SimpleNamespace(returncode=pgrep, stdout="")
            return SimpleNamespace(returncode=1, stdout="")  # systemctl stop failed
        console = object.__new__(self.module.Console)
        console.name = "fixture.service"
        console.stop = lambda: run(["systemctl", "--user", "stop"])
        console.server_alive, console.server_pid = (lambda: alive), (lambda: pid)
        with patch.object(self.module.subprocess, "run", run), patch.object(self.module, "CGROUP_ROOT", root):
            return console.stop_observed(self.native), calls

    def test_a_writer_counts_as_gone_only_on_positive_evidence(self):
        inactive = "LoadState=loaded\nActiveState=inactive\nControlGroup=GROUP\n"
        # SabioAstra's case: stop fails, the unit is still active, tmux unreachable.
        self.assertFalse(self.stop_evidence(show="LoadState=loaded\nActiveState=active\nControlGroup=GROUP\n",
                                            populated=1)[0])
        self.assertFalse(self.stop_evidence(show="LoadState=loaded\nActiveState=deactivating\nControlGroup=GROUP\n",
                                            populated=1)[0])
        # systemd unreachable: no answer, or an error.
        self.assertFalse(self.stop_evidence(raises=True)[0])
        self.assertFalse(self.stop_evidence(show=(1, ""))[0])
        self.assertFalse(self.stop_evidence(show="LoadState=loaded\n")[0], "a partial answer")
        # The unit inactive, but a child process left in its cgroup.
        self.assertFalse(self.stop_evidence(show=inactive, populated=1)[0])
        # A cgroup systemd names but nobody can read.
        self.assertFalse(self.stop_evidence(show=inactive)[0])
        # tmux answering is a live server, whatever systemd says.
        self.assertFalse(self.stop_evidence(show=inactive, populated=0, alive=True)[0])
        self.assertFalse(self.stop_evidence(show=inactive, populated=0, pid=4242)[0])
        # A Claude process on this session outside the unit, or a process table pgrep could not scan.
        self.assertFalse(self.stop_evidence(show=inactive, populated=0, pgrep=0)[0])
        self.assertFalse(self.stop_evidence(show=inactive, populated=0, pgrep=2)[0])
        # A clean stop: inactive (or failed, or unloaded), nothing left anywhere.
        gone, calls = self.stop_evidence(show=inactive, populated=0)
        self.assertTrue(gone)
        self.assertEqual(calls, ["systemctl", "systemctl", "pgrep"])
        self.assertTrue(self.stop_evidence(show="LoadState=loaded\nActiveState=failed\nControlGroup=\n")[0])
        self.assertTrue(self.stop_evidence(show="LoadState=not-found\nActiveState=inactive\nControlGroup=\n")[0])

    def test_an_unconfirmed_stop_holds_and_the_next_delivery_tries_again(self):
        prior = {"sessionId": self.native, "scope": self.module.account_scope("base-scope", self.origin)}
        observed = iter([False, True])
        self.console.stop_observed = lambda *_: self.events.append("stop") or next(observed)
        member, _, moved = self.select(prior)
        self.assertEqual((member, moved), ({"reason": "console_stop_unconfirmed"}, False))
        self.assertEqual(self.events, ["stop"])
        # The held original's redelivery selects again; the stop is now observed.
        member, _, moved = self.select(prior)
        self.assertTrue(moved)
        self.assertEqual(self.events, ["stop", "stop", ("hand_off", self.origin["email"], self.target["email"],
                                                         self.native)])

    def test_a_seat_proxy_adoption_copies_nothing_before_the_writer_is_observed_gone(self):
        exported = []
        profile = {"configurationDirectory": "/fixture/body", "workspace": "/fixture-ws"}
        with patch.object(self.module, "proxy_route_origin", return_value=Path("/fixture/a")), \
                patch.object(self.module, "observed_stop", return_value=False), \
                patch.object(self.module.account_pool, "export_session", lambda *a, **_: exported.append(a)):
            self.assertEqual(self.module.adopt_proxy_route(self.console, profile, self.native),
                             "console_stop_unconfirmed")
        self.assertEqual(exported, [])

    def test_pinned_slot_reattests_scope_when_handoff_committed_but_start_failed(self):
        prior = {"sessionId": self.native, "scope": "retained-origin"}
        member, scope, moved = self.select(prior, select=lambda *_, **__: self.target, proved_handoff=True)
        self.assertEqual(member["previousScope"], prior["scope"])
        self.assertEqual(scope, self.module.account_scope("base-scope", self.target))
        self.assertTrue(moved)
        self.assertEqual(self.events, [])

    def test_busy_console_and_failed_copy_do_not_move(self):
        prior = {"sessionId": self.native, "scope": self.module.account_scope("base-scope", self.origin)}
        self.console.working = lambda: True
        member, _, moved = self.select(prior)
        self.assertEqual((member["reason"], moved), ("console_writer_busy", False))
        self.assertEqual(self.events, [])
        self.console.working = lambda: False
        member, scope, moved = self.select(prior, hand_off=lambda pool, **_: {"reason": "claude_continuation_history_unverified"})
        self.assertEqual((member["reason"], moved, scope), ("claude_continuation_history_unverified", False, "base-scope"))

    def test_no_offer_or_acknowledgement_keeps_the_refusal(self):
        prior = {"sessionId": self.native, "scope": self.module.account_scope("base-scope", self.origin)}
        refusal = {"reason": "claude_pinned_subscription_unavailable", "resetsAt": 5}
        member, _, moved = self.select(prior, select=lambda *_, **__: refusal)
        self.assertEqual((member, moved), (refusal, False))
        seen = {}
        def select(*_, **kwargs):
            seen.update(kwargs)
            return self.offer()
        member, _, moved = self.select(prior, select=select, allow=False)
        self.assertFalse(seen["allowHandoff"])
        self.assertFalse(moved)
        self.assertIn("reason", member)

    def test_fresh_and_pinned_sessions_keep_their_scopes(self):
        fresh = {**self.origin}
        member, scope, moved = self.select(None, select=lambda *_, **__: fresh)
        self.assertEqual((scope, moved), (self.module.account_scope("base-scope", self.origin), False))
        prior = {"sessionId": self.native, "scope": "kept"}
        member, scope, moved = self.select(prior, select=lambda *_, **__: fresh)
        self.assertEqual((scope, moved), ("base-scope", False))


# Synthetic screens of Claude Code's usage-limit menu variants (2.1.331).
QUOTA_MENU_HEAD = "  You've hit your limit\n\n  What do you want to do?\n\n"
QUOTA_MENU_FOOT = "\n\n  Enter to confirm · Esc to cancel\n"
QUOTA_MENUS = {
    "five_hour": ["Stop and wait for limit to reset", "Wait here, then continue automatically at 4:10pm",
                  "Switch to a different model"],
    "weekly": ["Stop and wait for limit to reset", "Wait here, then continue automatically when the limit resets",
               "Upgrade your plan"],
    "armed": ["Stop", "Don’t continue automatically", "Wait here, then continue automatically shortly"],
    "admin": ["Stop", "Ask your admin for more usage"],
    "credits": ["Stop", "Switch to usage credits", "Add funds to continue with extra usage"],
}


def quota_menu_screen(labels, selected=0):
    lines = [f"  {'❯' if index == selected else ' '} {index + 1}. {label}" for index, label in enumerate(labels)]
    return QUOTA_MENU_HEAD + "\n".join(lines) + QUOTA_MENU_FOOT


class QuotaRootCause(unittest.TestCase):
    def test_every_quota_menu_variant_is_recognized_and_other_dialogs_block_without_quota(self):
        console = load_console()
        for name, labels in QUOTA_MENUS.items():
            with self.subTest(name):
                self.assertTrue(console.quota_menu(quota_menu_screen(labels)))
                self.assertTrue(console.blocking_dialog(quota_menu_screen(labels)))
        permission = "Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel"
        self.assertFalse(console.quota_menu(permission))
        self.assertTrue(console.blocking_dialog(permission))
        trust = "Do you trust the files in this folder?\n ❯ 1. Yes, proceed\n   2. No, exit\n\n Enter to confirm · Esc to cancel"
        self.assertFalse(console.quota_menu(trust))
        self.assertTrue(console.blocking_dialog(trust))
        # Conversation text that quotes a menu, and an idle composer, are not dialogs.
        self.assertFalse(console.blocking_dialog("● 1. first point\n  2. second point\n────────────────\n❯\n────────────────\n"))
        self.assertFalse(console.quota_menu("What do you want to do?\n 1. Stop\n Enter to confirm · Esc to cancel"))

    def test_quota_menu_is_dismissed_with_its_stop_option_before_rotating(self):
        console = load_console()
        idle = "────────────────\n❯ \n────────────────\n  ? for shortcuts"
        for name, labels in QUOTA_MENUS.items():
            with self.subTest(name):
                state = {"selected": 2 if name == "armed" else 1, "closed": False, "keys": []}
                stop = next(index for index, label in enumerate(labels)
                            if label in ("Stop and wait for limit to reset", "Don’t continue automatically", "Stop"))

                class Screen:
                    def screen(self):
                        return idle if state["closed"] else quota_menu_screen(labels, state["selected"])

                    def key(self, name_):
                        state["keys"].append(name_)
                        if name_ == "Down":
                            state["selected"] = min(state["selected"] + 1, len(labels) - 1)
                        elif name_ == "Up":
                            state["selected"] = max(state["selected"] - 1, 0)
                        elif name_ == "Enter":
                            state["closed"] = True
                            state["chosen"] = labels[state["selected"]]

                self.assertTrue(console.dismiss_quota_menu(Screen(), timeout=.5))
                self.assertEqual(state["keys"][-1], "Enter")
                expected = "Don’t continue automatically" if name == "armed" else labels[stop]
                self.assertEqual(state["chosen"], expected)

    def test_dated_weekly_refusal_text_resolves_its_reset(self):
        console = load_console()
        text = "You've hit your weekly limit · resets Dec 7, 1am (UTC)"
        seen = datetime(2026, 12, 5, 18, 28, tzinfo=timezone.utc).timestamp()
        reset = int(datetime(2026, 12, 7, 1, 0, tzinfo=timezone.utc).timestamp())
        row = dict(type="assistant", error="rate_limit", sessionId="s",
                   timestamp="2026-12-05T18:28:00.000Z",
                   message={"model": "<synthetic>", "content": [{"type": "text", "text": text}]})
        self.assertEqual(console.native_quota_limit(row, now=seen), {"window": "seven_day", "resets_at": reset})
        self.assertEqual(console.subscription_limit(row, "s"), {"window": "seven_day", "resets_at": reset})
        # A date already past this year belongs to the next one.
        late = datetime(2026, 12, 31, 12, tzinfo=timezone.utc).timestamp()
        wrapped = dict(row, message={"model": "<synthetic>", "content": [
            {"type": "text", "text": "You've hit your weekly limit · resets Jan 2, 3:30pm (UTC)"}]})
        self.assertEqual(console.native_quota_limit(wrapped, now=late)["resets_at"],
                         int(datetime(2027, 1, 2, 15, 30, tzinfo=timezone.utc).timestamp()))
        # The undated forms keep their meaning.
        five = dict(row, message={"model": "<synthetic>", "content": [
            {"type": "text", "text": "You've hit your 5-hour limit · resets 9pm (UTC)"}]})
        self.assertEqual(console.subscription_limit(five, "s")["resets_at"],
                         int(datetime(2026, 12, 5, 21, tzinfo=timezone.utc).timestamp()))

    def test_retained_receipt_accepts_an_answer_that_met_an_earlier_goal(self):
        console = load_console()
        with TemporaryDirectory(prefix="claude-console-goal-met-") as root:
            path = Path(root) / "native.jsonl"
            native, original, first, answer, status, summary, terminal = [str(uuid4()) for _ in range(7)]
            rows = [
                dict(type="user", uuid=first, message={"content": f"[Gateway original {original}]\nWork."}),
                dict(type="assistant", uuid=answer, parentUuid=first,
                     message={"content": "Native reply", "stop_reason": "end_turn"}),
                dict(type="attachment", uuid=status, parentUuid=answer,
                     attachment={"type": "goal_status", "met": True, "condition": "An earlier goal."}),
                dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=status,
                     preventedContinuation=False),
                dict(type="system", subtype="turn_duration", uuid=terminal, parentUuid=summary),
            ]
            path.write_text("".join(json.dumps(dict(sessionId=native, **row)) + "\n" for row in rows))
            path.chmod(0o600)
            self.assertEqual(console.retained_terminal_receipt(path, native, original)["terminalId"], terminal)
            rows[2]["attachment"]["met"] = False
            path.write_text("".join(json.dumps(dict(sessionId=native, **row)) + "\n" for row in rows))
            with self.assertRaises(ValueError):
                console.retained_terminal_receipt(path, native, original)

    def test_ordinary_turn_with_a_correction_settles_when_its_reply_meets_an_earlier_goal(self):
        # The shape of a real turn after an account switch: a pasted
        # original, tool work, a correction absorbed as a queued command, an
        # end_turn reply, then a met goal_status chained before the Stop
        # receipt and turn_duration. Synthetic text only.
        harness = r"""import importlib.util, json, sys
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
state = Path(sys.argv[2])
native = sys.argv[3]
transcript = state / "transcript.jsonl"
worker.cmw.workspace_transcript = lambda *_: transcript
worker.cmw.account_verified = lambda *_: True
ids = {}

def append(rows):
    with transcript.open("a") as out:
        out.write("".join(json.dumps(dict(sessionId=native, isSidechain=False, **row)) + "\n" for row in rows))

def paste(packet):
    if "root" not in ids:
        ids["root"], ids["tool"], ids["result"] = [str(uuid4()) for _ in range(3)]
        append([
            dict(type="user", uuid=ids["root"], message={"content": "<pasted_content>" + packet + "</pasted_content>"}),
            dict(type="assistant", uuid=ids["tool"], parentUuid=ids["root"], requestId="req_1",
                 message={"stop_reason": "tool_use", "content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {}}]}),
            dict(type="user", uuid=ids["result"], parentUuid=ids["tool"],
                 message={"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "ok"}]}),
        ])
        return True
    queued, answer, status, summary, terminal = [str(uuid4()) for _ in range(5)]
    append([
        dict(type="attachment", uuid=queued, parentUuid=ids["result"],
             attachment={"type": "queued_command", "prompt": packet}),
        dict(type="assistant", uuid=answer, parentUuid=queued, requestId="req_2",
             message={"stop_reason": "end_turn", "content": [{"type": "text", "text": "Synthetic reply."}]}),
        dict(type="attachment", uuid=status, parentUuid=answer,
             attachment={"type": "goal_status", "met": True, "condition": "A goal set in an earlier turn."}),
        dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=status,
             preventedContinuation=False),
        dict(type="system", subtype="turn_duration", uuid=terminal, parentUuid=summary),
    ])
    return True

console = SimpleNamespace(state=state, owned_server=lambda: True,
                          running_session=lambda: native, screen=lambda: "", paste=paste,
                          server_alive=lambda: True, working=lambda: False)
start = worker.cmw.frame(3)
coordinates = {key: start[key] for key in ("schema", "inputId", "sessionId")}
def outcome(value):
    worker.cmw.send(coordinates, "outcome", outcome=value)
worker.run_turn({"workspace": str(state)}, "fixture-scope", "", {}, start, coordinates, outcome,
                console, False, None)
"""
        with TemporaryDirectory(prefix="claude-console-goal-reply-") as root:
            native, steer = str(uuid4()), str(uuid4())
            coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
            child = subprocess.Popen(["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE), root, native],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
            with child:
                try:
                    send(child, dict(**coords, type="start", freshNativeSessionId=native,
                                     text="Fixture original", humanOriginal=True))
                    self.assertEqual(read(child)["type"], "prepare_submission")
                    send(child, dict(**coords, type="submission_decision", committed=True,
                                     observeAcceptance=True, steering=True))
                    self.assertEqual(read(child)["type"], "steer_ready")
                    self.assertEqual(read(child)["type"], "input_accepted")
                    send(child, dict(**coords, type="steer", id=steer, text="Synthetic correction"))
                    self.assertEqual(read(child), dict(**coords, type="steer_accepted", ids=[steer]))
                    self.assertEqual(read(child), dict(**coords, type="steer_result", ids=[steer], text=None))
                    result = read(child)["outcome"]
                    self.assertEqual(result, dict(phase="completed", sessionId=native,
                                                  text="Synthetic reply.", steerSubmitted=[steer]))
                    self.assertEqual(child.wait(timeout=4), 0)
                finally:
                    if child.poll() is None:
                        child.kill()


FIRST_WORDS_HARNESS = r"""import importlib.util, json, sys
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
state, native, words, mode = Path(sys.argv[2]), sys.argv[3], sys.argv[4], sys.argv[5]
transcript = state / "transcript.jsonl"
worker.cmw.workspace_transcript = lambda *_: transcript
worker.cmw.account_verified = lambda *_: True
worker.ensure_forwarder = lambda *_: None
owed = state / worker.STEERS_OWED

def paste(packet):
    (state / "opening-at-paste").write_text("".join(path.read_text() for path in state.glob("first-words-*.json")))
    if mode.startswith("unheard"):  # The guard let the tools run without words.
        worker.goal_guard.opening_unheard(state, start["inputId"]).touch()
    if mode == "sent":  # Gateway's receipt arrived.
        path = worker.goal_guard.opening_path(state, start["inputId"])
        path.write_text(json.dumps({**json.loads(path.read_text()), "answered": "words"}))
    (state / "owed-at-paste").write_text(owed.read_text() if owed.exists() else "")
    root, text, tool, result, later, answer, summary, terminal = [str(uuid4()) for _ in range(8)]
    rows = [dict(type="user", uuid=root, message={"content": packet})]
    if words:
        rows += [
            dict(type="assistant", uuid=text, parentUuid=root, requestId="req_1",
                 message={"id": "msg_1", "stop_reason": "tool_use", "content": [{"type": "text", "text": words}]}),
            dict(type="assistant", uuid=tool, parentUuid=text, requestId="req_1",
                 message={"id": "msg_1", "stop_reason": "tool_use", "content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {}}]}),
            dict(type="user", uuid=result, parentUuid=tool,
                 message={"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "ok"}]}),
            dict(type="assistant", uuid=later, parentUuid=result, requestId="req_2",
                 message={"id": "msg_2", "stop_reason": "tool_use", "content": [{"type": "text", "text": "Later narration."}]})]
    rows += [
        dict(type="assistant", uuid=answer, parentUuid=rows[-1]["uuid"], requestId="req_3",
             message={"id": "msg_3", "stop_reason": "end_turn", "content": [{"type": "text", "text": "The answer."}]}),
        dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=answer, preventedContinuation=False),
        dict(type="system", subtype="turn_duration", uuid=terminal, parentUuid=summary)]
    if mode == "unheard-dies":
        rows = rows[:1]
    with transcript.open("a") as out:
        out.write("".join(json.dumps(dict(sessionId=native, isSidechain=False, **row)) + "\n" for row in rows))
    if mode.endswith("dies"):
        worker.os._exit(9)
    return True

console = SimpleNamespace(state=state, owned_server=lambda: True,
                          running_session=lambda: native, screen=lambda: "", paste=paste,
                          server_alive=lambda: True, working=lambda: False)
start = worker.cmw.frame(3)
coordinates = {key: start[key] for key in ("schema", "inputId", "sessionId")}
def outcome(value):
    (state / "owed-at-end").write_text(owed.read_text() if owed.exists() else "")
    worker.cmw.send(coordinates, "outcome", outcome=value)
worker.run_turn({"workspace": str(state), "forward": {"chat": "100", "thread": "7", "gateway": "gw", "config": "cfg"}},
                "fixture-scope", "", {}, start, coordinates, outcome, console, False, None)
"""


class FirstWords(unittest.TestCase):
    """The first words of a turn a paired human opened (#1687): owed before its
    tools, sent at once as their own message and never again in the answer."""

    def turn(self, root, *, text="Arreglá el login.", words="Entendí: el login falla. Lo reviso.", human=True,
             mode="", posted=None):
        """(whether the turn owed words at paste, the words its opening posts, the final answer)."""
        native, state = str(uuid4()), Path(root)
        self.coords = coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
        child = subprocess.Popen(["/usr/bin/python3", "-B", "-c", FIRST_WORDS_HARNESS, str(CONSOLE), root, native,
                                  words, mode], stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
        answer = None
        with child:
            try:
                send(child, dict(**coords, type="start", freshNativeSessionId=native, text=text,
                                 humanOriginal=human, routedHuman=not human))
                self.assertEqual(read(child)["type"], "prepare_submission")
                send(child, dict(**coords, type="submission_decision", committed=True, observeAcceptance=True))
                if mode.endswith("dies"):
                    self.assertEqual(child.wait(timeout=4), 9)
                else:
                    self.assertEqual(read(child)["type"], "input_accepted")
                    outcome = read(child)["outcome"]
                    self.assertEqual((child.wait(timeout=4), outcome["phase"]), (0, "completed"))
                    self.assertFalse((state / "steers-owed.json").exists())
                    answer = outcome["text"]
            finally:
                if child.poll() is None:
                    child.kill()
        owed = (state / "owed-at-paste").read_text()
        if owed:
            owed = json.loads(owed)
            self.assertEqual((owed["opening"], owed["turn"], owed["steers"]), (coords["inputId"], coords["inputId"], []))
        # A forwarder started only now: everything it needs outlived the worker.
        forwarder, posted = load_console().forwarder, {} if posted is None else posted

        def gateway(_gateway, _config, _chat, _thread, source, text, meta=""):
            kind = "same" if source in posted else "new"
            posted.setdefault(source, text)
            return True, {"queued": True, "receipt": kind}
        for _ in range(2):
            self.assertIsNot(forwarder.first_words_step(state, "100", "7", "gw", "cfg", send=gateway), False)
        return bool(owed), list(posted.values()), answer

    def routed(self, origin_thread=7, **author):
        source = {"author": None, "original_human_author": 100, "target": {"chat_id": 1, "thread_id": 7},
                  "source_message": {"chat_id": 1, "thread_id": origin_thread, "message_id": None}, **author}
        return ("[Interaction controller]\nRelayed input; authorship is in provenance.\n"
                f"Transport provenance: {json.dumps(source)}\nCurrent attributed input:\nArreglá el login.")

    def test_they_are_posted_once_and_the_answer_does_not_repeat_them(self):
        with TemporaryDirectory(prefix="first-words-") as root:
            self.assertEqual(self.turn(root), (True, ["Entendí: el login falla. Lo reviso."], "The answer."))
            # Recorded before the original was typed.
            opening = json.loads((Path(root) / "opening-at-paste").read_text())
            self.assertEqual((opening["turn"], opening["answered"], opening["notice"]), (self.coords["inputId"], None, None))

    def test_a_worker_that_dies_after_typing_loses_nothing_and_widens_nothing(self):
        with TemporaryDirectory(prefix="first-words-") as root:
            self.assertEqual(self.turn(root, mode="dies"), (True, ["Entendí: el login falla. Lo reviso."], None))
        with TemporaryDirectory(prefix="first-words-") as root:
            self.assertEqual(self.turn(root, text=self.routed(origin_thread=1), human=False, mode="dies"),
                             (True, [], None))

    def test_the_tools_stay_owed_until_the_receipt_not_until_the_text(self):
        for mode, owed in (("", True), ("sent", False)):
            with TemporaryDirectory(prefix="first-words-") as root:
                self.turn(root, mode=mode)
                self.assertEqual("opening" in (Path(root) / "owed-at-end").read_text(), owed, mode)

    def test_work_without_words_is_told_once_by_the_system_also_without_the_worker(self):
        notice = load_console().forwarder.UNHEARD_NOTICE
        with TemporaryDirectory(prefix="first-words-") as root:
            # The guard let the tools run; the worker died before anybody said so.
            self.assertEqual(self.turn(root, mode="unheard-dies", words=""), (True, [notice], None))
        with TemporaryDirectory(prefix="first-words-") as root:
            # The worker ended its turn first: its cleanup keeps the mark, and the answer makes it obsolete.
            self.assertEqual(self.turn(root, mode="unheard", words=""), (True, [], "The answer."))

    def test_an_input_submitted_again_keeps_what_its_opening_still_owes(self):
        module = load_console()
        with TemporaryDirectory(prefix="first-words-") as root:
            state, turn = Path(root), str(uuid4())
            path = module.goal_guard.opening_path(state, turn)
            for facts in ({}, {"audience": "withheld", "root": True}, {"pieces": [["a", "a", "x"]]},
                          {"replies": [["s", "a", "x"]]}, {"notice": "owed"}, {"answered": "words"}):
                self.assertTrue(module.owe_first_words(state, turn, state / "transcript.jsonl", 0))
                path.write_text(json.dumps({**json.loads(path.read_text()), **facts}))
                kept = path.read_text()
                self.assertFalse(module.owe_first_words(state, turn, state / "transcript.jsonl", 5), facts)
                self.assertEqual(path.read_text(), kept)
                path.unlink()
            # One that cannot be read now may still owe something.
            path.mkdir()
            self.assertFalse(module.owe_first_words(state, turn, state / "transcript.jsonl", 5))

    def test_a_turn_without_tools_sends_only_its_answer(self):
        with TemporaryDirectory(prefix="first-words-") as root:
            self.assertEqual(self.turn(root, words=""), (True, [], "The answer."))

    def test_an_original_written_in_the_web_view_of_this_topic_counts_the_same(self):
        with TemporaryDirectory(prefix="first-words-") as root:
            self.assertEqual(self.turn(root, text=self.routed(), human=False)[:2],
                             (True, ["Entendí: el login falla. Lo reviso."]))

    def test_an_answer_that_goes_elsewhere_is_owed_but_not_widened(self):
        with TemporaryDirectory(prefix="first-words-") as root:
            self.assertEqual(self.turn(root, text=self.routed(origin_thread=1), human=False)[:2], (True, []))

    def test_session_requests_goals_and_heartbeats_are_untouched(self):
        request = self.routed(author={"kind": "session_request"}, original_human_author=None)
        for text in (request, "Goal round.", "Transport provenance: {}"):
            with TemporaryDirectory(prefix="first-words-") as root:
                self.assertEqual(self.turn(root, text=text, human=False), (False, [], "The answer."))

    def test_the_owed_words_and_owed_steers_share_one_record(self):
        module = load_console()
        with TemporaryDirectory(prefix="first-words-") as root:
            state, turn, steer = Path(root), str(uuid4()), str(uuid4())
            owed = state / module.STEERS_OWED
            module.owe_first_words(state, turn)
            self.assertEqual(owed.stat().st_mode & 0o777, 0o600)
            module.owe_steer_reply(state, turn, steer, True)
            module.release_steer_replies(state, {steer})
            self.assertEqual(json.loads(owed.read_text())["opening"], turn)
            module.owe_steer_reply(state, turn, steer, True)
            module.release_steer_replies(state, (), opening=True)
            self.assertNotIn("opening", json.loads(owed.read_text()))
            module.release_steer_replies(state, {steer})
            self.assertFalse(owed.exists())


REARM_HARNESS = r"""import importlib.util, json, sys
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
worker.TURN_DEADLINE_SECONDS, worker.DEADLINE_GRACE_SECONDS, worker.DEADLINE_STEER_CUTOFF_SECONDS = 12, 1, 1
state, native, mode = Path(sys.argv[2]), sys.argv[3], sys.argv[4]
transcript = state / "transcript.jsonl"
worker.cmw.workspace_transcript = lambda *_: transcript
worker.cmw.account_verified = lambda *_: True
worker.ensure_forwarder = lambda *_: None
RULE = "\u2500" * 20
FOOTER = f"\n{RULE}\n  2 background agents"
screen = {"now": f"{RULE}\n\u276f \n{RULE}\n  2 background agents"}

def lines(rows):
    return "".join(json.dumps(dict(sessionId=native, isSidechain=False, **row)) + "\n" for row in rows)

def append(rows):
    with transcript.open("a") as out:
        out.write(lines(rows))

def finished(parent, text, met=False):
    # A finished reply with its Stop receipt; met: it met the native goal.
    answer, status, summary, duration = [str(uuid4()) for _ in range(4)]
    return [dict(type="assistant", uuid=answer, parentUuid=parent, requestId=f"req_{answer}",
                 message={"id": f"msg_{answer}", "stop_reason": "end_turn", "content": [{"type": "text", "text": text}]}),
            *([dict(type="attachment", uuid=status, parentUuid=answer,
                    attachment={"type": "goal_status", "met": True, "condition": "finish"})] if met else []),
            dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=status if met else answer,
                 preventedContinuation=False),
            dict(type="system", subtype="turn_duration", uuid=duration, parentUuid=summary)]

def guarded(parent, text):
    # A finished reply after which the guard's Stop answer ends the continuation.
    answer = finished(parent, text)[0]
    return [answer, dict(type="system", subtype="stop_hook_summary", uuid=str(uuid4()), parentUuid=answer["uuid"],
                         preventedContinuation=True, stopReason="[human-waiting guard] the human is waiting")]

def report():
    notice = str(uuid4())
    return [dict(type="user", uuid=notice, message={"content": "<task-notification>done</task-notification>"}),
            *finished(notice, "Background report.")]

def command(text):
    with (state / "typed").open("a") as out:
        out.write(text + "\n")
    root = str(uuid4())
    if mode.startswith("guard"):  # The human-waiting guard ends the unmet goal's step.
        return append([dict(type="attachment", uuid=root, attachment={
            "type": "goal_status", "sentinel": True, "met": False, "condition": "finish"}), *guarded(root, "Step done.")])
    append([dict(type="attachment", uuid=root, attachment={
        "type": "goal_status", "sentinel": True, "met": False, "condition": "finish"}),
        *finished(root, "Goal done.", met=True), *(report() if mode == "report-before-settle" else [])])

def paste(packet):
    queued = str(uuid4())
    text = "Human answered." if mode.startswith("human") else "Steer answered."
    append([dict(type="user", uuid=queued, message={"content": packet}),
            *(guarded if mode == "guard-again" else finished)(queued, text)])
    if mode == "human-dies":
        worker.os._exit(9)
    return True

append([dict(type="attachment", uuid="g1", attachment={
    "type": "goal_status", "sentinel": True, "met": False, "condition": "finish"})])
offset = transcript.stat().st_size
if mode == "queued-human":
    append([dict(type="attachment", attachment={
        "type": "queued_command", "prompt": f"[Gateway original {uuid4()}]\nPar\u00e1."})])
if mode == "queued-session":
    append([dict(type="attachment", attachment={
        "type": "queued_command", "prompt": f"[Gateway original {uuid4()}]\n[attributed session context]\nResult"})])
if mode == "draft":
    screen["now"] = f"{RULE}\n\u276f \n  a second line being written\n{FOOTER}"
if mode == "draft-glyph":
    screen["now"] = f"{RULE}\n\u276f a first line\n  and a second \u276f\n{FOOTER}"
if mode == "unclear":
    screen["now"] = "\u276f "
if mode == "busy":
    screen["now"] = f"\u273b Thinking\u2026\n\n{RULE}\n\u276f \n{RULE}\n  esc to interrupt"
console = SimpleNamespace(state=state, owned_server=lambda: True, running_session=lambda: native,
                          screen=lambda: screen["now"], command=command, paste=paste,
                          server_alive=lambda: True, working=lambda: False)
start = worker.cmw.frame(3)
if not mode.startswith("human"):
    start["nativeGoalRearm"] = {"goalId": "g1", "offset": offset}
coordinates = {key: start[key] for key in ("schema", "inputId", "sessionId")}
def outcome(value):
    if mode == "report-at-close":
        # Between the last poll and the cleanup: a whole report, then half a row.
        second = lines(report()).replace("Background report.", "Second report.")
        cut = second.index("Second report.") + 6
        with transcript.open("a") as out:
            out.write(lines(report()) + second[:cut])
        (state / "rest").write_text(second[cut:])
    worker.cmw.send(coordinates, "outcome", outcome=value)
worker.run_turn({"workspace": str(state)}, "fixture-scope", "", {}, start, coordinates, outcome, console, False, None)
"""


class RearmedGoal(unittest.TestCase):
    """A goal re-armed while background work runs (#1690): that work can report
    at any moment, and the human can write at any moment."""

    def turn(self, root, mode, steer=None, native=None):
        native, started, human = native or str(uuid4()), time.monotonic(), mode.startswith("human")
        coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
        child = subprocess.Popen(["/usr/bin/python3", "-B", "-c", REARM_HARNESS, str(CONSOLE), root, native, mode],
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
        with child:
            try:
                send(child, dict(**coords, type="start", resume={"sessionId": native, "scope": "fixture-scope"},
                                 freshNativeSessionId=native, routedHuman=False, humanOriginal=human or steer is not None,
                                 **({"text": "Hola"} if human else {"text": "/goal finish", "nativeGoalCommand": True})))
                self.assertEqual(read(child)["type"], "prepare_submission")
                send(child, dict(**coords, type="submission_decision", committed=True, steering=steer is not None))
                if mode == "human-dies":
                    self.assertEqual(child.wait(timeout=4), 9)
                    return None
                while (frame := read(child))["type"] != "outcome":
                    if frame["type"] == "steer_ready" and steer:
                        time.sleep(1)  # The goal is finished and settling.
                        send(child, dict(**coords, type="steer", id=steer, text="¿Y los tests?"))
                self.assertEqual(child.wait(timeout=4), 0)
            finally:
                if child.poll() is None:
                    child.kill()
        self.assertLess(time.monotonic() - started, 9)
        return frame["outcome"]

    def forwarded(self, root, cursor_from=0):
        """What a (re)started forwarder posts of the whole transcript, by source."""
        state, posted = Path(root), []
        forwarder, path = load_console().forwarder, state / "transcript.jsonl"
        saved = state / "forwarder-cursor"
        if not saved.exists():
            forwarder.save_state(saved, {"path": str(path), "offset": cursor_from, "scanned": 0, "pending": None, "done": 0})
        self.assertTrue(forwarder.step(state, "100", "7", "gw", "cfg", None, forwarder.load_state(saved, path), path,
                                       send=lambda *args: posted.append(args[5]) or True))
        return posted

    def test_a_report_that_lands_while_the_turn_closes_is_the_forwarder_s(self):
        with TemporaryDirectory(prefix="rearm-") as root:
            outcome = self.turn(root, "report-at-close")
            self.assertEqual((outcome["phase"], outcome["text"]), ("completed", "Goal done."))
            self.assertEqual(self.forwarded(root), ["Background report."])
            with (Path(root) / "transcript.jsonl").open("a") as out:  # The half-written row is completed.
                out.write((Path(root) / "rest").read_text())
            self.assertEqual(self.forwarded(root), ["Second report."])
            self.assertEqual(self.forwarded(root), [])

    def test_a_report_before_the_settle_neither_reopens_nor_replaces_the_goal(self):
        with TemporaryDirectory(prefix="rearm-") as root:
            outcome = self.turn(root, "report-before-settle")
            self.assertEqual((outcome["phase"], outcome["text"]), ("completed", "Goal done."))
            self.assertEqual(self.forwarded(root), ["Background report."])
            self.assertEqual(self.forwarded(root), [])

    def test_a_human_steer_while_the_finished_goal_settles_is_answered(self):
        with TemporaryDirectory(prefix="rearm-") as root:
            outcome = self.turn(root, "steer", steer=str(uuid4()))
            self.assertEqual((outcome["phase"], outcome["text"]), ("completed", "Steer answered."))
            self.assertEqual(self.forwarded(root), ["Goal done."])

    def test_a_human_steer_after_the_guard_ended_the_unmet_goal_s_step_is_answered(self):
        for mode in ("guard", "guard-again"):
            with TemporaryDirectory(prefix="rearm-") as root:
                outcome = self.turn(root, mode, steer=str(uuid4()))
                self.assertEqual((outcome["phase"], outcome["text"]), ("completed", "Steer answered."), mode)
                self.assertEqual(self.forwarded(root), ["Step done."])
                # The native goal's own status is untouched.
                self.assertFalse(load_console().goal_guard.goal_state(Path(root) / "transcript.jsonl") is None)

    def test_a_second_turn_before_the_forwarder_runs_hides_no_report(self):
        with TemporaryDirectory(prefix="rearm-") as root:
            native, rows = str(uuid4()), Path(root) / "turn-rows"
            self.turn(root, "report-before-settle", native=native)
            # An independent report between the turns, and a worker that dies:
            # Gateway recovers that answer from the transcript, so it is not posted.
            self.assertEqual(self.turn(root, "human", native=native)["text"], "Human answered.")
            self.turn(root, "human-dies", native=native)
            self.assertEqual(json.loads(rows.read_text())[-1][2], None)
            self.assertEqual(self.turn(root, "human", native=native)["text"], "Human answered.")
            self.assertEqual(len(json.loads(rows.read_text())), 3)  # Two of them touch: one entry.
            self.assertEqual(self.forwarded(root), ["Background report."])
            self.assertEqual(self.forwarded(root), [])
            # Once the cursor passed them the closed turns are dropped.
            self.turn(root, "human", native=native)
            self.assertEqual(len(json.loads(rows.read_text())), 1)
            self.assertEqual(self.forwarded(root), [])

    def test_the_rows_of_a_turn_from_before_this_record_stay_its_own(self):
        module = load_console()
        with TemporaryDirectory(prefix="rearm-") as root:
            state, transcript = Path(root), Path(root) / "a.jsonl"
            transcript.write_text("x" * 50)
            (state / "forward-from").write_text("40")
            module.record_turn_rows(state, transcript, 50)
            self.assertEqual(module.forwarder.turn_rows(state, transcript), ([(0, 40)], 50))
            module.record_turn_rows(state, transcript, 50, 50)  # It took no row.
            self.assertEqual(module.forwarder.turn_rows(state, transcript), ([(0, 40)], None))
            # Another session's turns stay until the cursor of that transcript passed them.
            module.record_turn_rows(state, state / "b.jsonl", 0, 10)
            module.record_turn_rows(state, transcript, 60, 70)
            self.assertEqual(module.forwarder.turn_rows(state, transcript)[0], [(0, 40), (60, 70)])
            self.assertEqual(module.forwarder.turn_rows(state, state / "b.jsonl")[0], [(0, 10)])

    def test_no_turn_is_forgotten_before_the_forwarder_read_it(self):
        # 300 turns closed while the forwarder was away, with one independent
        # report between two of them; every process starts anew.
        with TemporaryDirectory(prefix="rearm-") as root:
            state, transcript = Path(root), Path(root) / "transcript.jsonl"
            transcript.write_text("")
            (state / "forwarder-cursor").write_text(json.dumps({"path": str(transcript), "offset": 0, "scanned": 0}))

            def reply(text):
                with transcript.open("a") as out:
                    out.write(json.dumps({"type": "assistant", "uuid": str(uuid4()), "isSidechain": False, "message": {
                        "stop_reason": "end_turn", "content": [{"type": "text", "text": text}]}}) + "\n")
                return transcript.stat().st_size

            end = 0
            for index in range(300):
                start = end
                if index == 150:
                    start = reply("Background report.")
                elif index % 2:  # Rows that say nothing to anyone also separate turns.
                    with transcript.open("a") as out:
                        out.write(json.dumps({"type": "system", "uuid": str(uuid4())}) + "\n")
                    start = transcript.stat().st_size
                module = load_console() if index in (0, 256) else module
                module.record_turn_rows(state, transcript, start)
                end = reply(f"Answer {index}")
                module.record_turn_rows(state, transcript, start, end)
            (state / "transcript-path").write_text(str(transcript))
            kept = json.loads((state / module.forwarder.TURN_ROWS).read_text())
            self.assertEqual((kept[0][1], kept[-1][2], len(kept)), (0, end, 152))  # Touching turns are one entry.
            self.assertEqual(self.forwarded(root), ["Background report."])
            self.assertEqual(self.forwarded(root), [])
            module.record_turn_rows(state, transcript, end)
            self.assertEqual(json.loads((state / module.forwarder.TURN_ROWS).read_text()), [["transcript.jsonl", end, None]])

    def test_a_failed_read_forgets_no_turn(self):
        module = load_console()
        with TemporaryDirectory(prefix="rearm-") as root:
            state, transcript, rows = Path(root), Path(root) / "a.jsonl", Path(root) / "turn-rows"
            module.record_turn_rows(state, state / "b.jsonl", 10)
            # Where another transcript's open turn ended cannot be read now.
            module.record_turn_rows(state, transcript, 0, 5)
            self.assertEqual(json.loads(rows.read_text()), [["b.jsonl", 10, None], ["a.jsonl", 0, 5]])
            # The forwarder left b.jsonl: it never goes back to its rows.
            (state / "forwarder-cursor").write_text(json.dumps({"path": str(transcript), "offset": 0}))
            module.record_turn_rows(state, transcript, 7, 9)
            self.assertEqual(json.loads(rows.read_text()), [["a.jsonl", 0, 5], ["a.jsonl", 7, 9]])
            kept = rows.read_text()
            with patch.object(Path, "read_text", side_effect=PermissionError("I/O")), self.assertRaises(OSError):
                module.record_turn_rows(state, transcript, 9, 12)
            self.assertEqual(rows.read_text(), kept)

    def test_a_draft_that_ends_with_the_glyph_is_a_draft(self):
        module, rule = load_console(), "─" * 20
        screen = f"old ❯ text\n{rule}\n❯ first\n  second ❯\n{rule}\n  footer"
        self.assertEqual(module.composer_draft(screen), "first\n  second ❯")
        self.assertEqual(module.composer_draft(f"{rule}\n❯ \n{rule}\n  footer"), "")

    def test_a_queued_human_message_supersedes_it_and_an_attributed_one_does_not(self):
        with TemporaryDirectory(prefix="rearm-") as root:
            self.assertEqual(self.turn(root, "queued-human")["reason"], "claude_goal_rearm_held")
            self.assertFalse((Path(root) / "typed").exists())
            self.assertFalse((Path(root) / "goal-rearm.json").exists())
        with TemporaryDirectory(prefix="rearm-") as root:
            self.assertEqual(self.turn(root, "queued-session")["phase"], "completed")
            self.assertEqual((Path(root) / "typed").read_text(), "/goal finish\n")

    def test_a_draft_or_a_working_console_defers_it_without_a_keystroke(self):
        for mode in ("draft", "draft-glyph", "unclear", "busy"):
            with TemporaryDirectory(prefix="rearm-") as root:
                self.assertEqual(self.turn(root, mode), {"phase": "not_submitted", "reason": "claude_goal_rearm_held"})
                self.assertFalse((Path(root) / "typed").exists())
                request = json.loads((Path(root) / "goal-rearm.json").read_text())
                self.assertEqual((request["condition"], request["goalId"]), ("finish", "g1"))
                self.assertEqual(request["triedAt"], request["at"])


class ConsoleDeadline(unittest.TestCase):
    def test_goal_turn_closes_at_the_deadline_with_confirmed_corrections_and_leaves_late_ones_unsent(self):
        harness = r"""import importlib.util, json, sys
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
worker.TURN_DEADLINE_SECONDS = 4
worker.DEADLINE_STEER_CUTOFF_SECONDS = 2
worker.DEADLINE_GRACE_SECONDS = 30
state = Path(sys.argv[2])
native = sys.argv[3]
transcript = state / "transcript.jsonl"
pasted = state / "pasted.txt"
worker.cmw.workspace_transcript = lambda *_: transcript
worker.cmw.account_verified = lambda *_: True
ids = {}

def append(rows):
    with transcript.open("a") as out:
        out.write("".join(json.dumps(dict(sessionId=native, isSidechain=False, **row)) + "\n" for row in rows))

def paste(packet):
    with pasted.open("a") as out:
        out.write(packet.split("\n", 1)[0] + "\n")
    if "root" not in ids:
        ids["root"], ids["tool"] = str(uuid4()), str(uuid4())
        append([dict(type="user", uuid=ids["root"], message={"content": packet}),
                dict(type="assistant", uuid=ids["tool"], parentUuid=ids["root"], requestId="req_1",
                     message={"stop_reason": "tool_use", "content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {}}]})])
        return True
    # A long native goal keeps working: the correction is absorbed at the next
    # iteration and the goal continues after its Stop receipt.
    queued, status, summary = [str(uuid4()) for _ in range(3)]
    append([dict(type="attachment", uuid=queued, parentUuid=ids["tool"],
                 attachment={"type": "queued_command", "prompt": packet}),
            dict(type="attachment", uuid=status, parentUuid=queued,
                 attachment={"type": "goal_status", "met": False, "condition": "A long synthetic goal."}),
            dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=status,
                 preventedContinuation=False)])
    return True

console = SimpleNamespace(state=state, owned_server=lambda: True,
                          running_session=lambda: native, screen=lambda: "", paste=paste,
                          server_alive=lambda: True, working=lambda: True)
start = worker.cmw.frame(3)
coordinates = {key: start[key] for key in ("schema", "inputId", "sessionId")}
def outcome(value):
    worker.cmw.send(coordinates, "outcome", outcome=value)
worker.run_turn({"workspace": str(state)}, "fixture-scope", "", {}, start, coordinates, outcome,
                console, False, None)
"""
        with TemporaryDirectory(prefix="claude-console-deadline-") as root:
            native, early, late = str(uuid4()), str(uuid4()), str(uuid4())
            coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
            child = subprocess.Popen(["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE), root, native],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
            with child:
                try:
                    send(child, dict(**coords, type="start", freshNativeSessionId=native,
                                     text="Fixture original", humanOriginal=True))
                    self.assertEqual(read(child)["type"], "prepare_submission")
                    send(child, dict(**coords, type="submission_decision", committed=True,
                                     observeAcceptance=True, steering=True))
                    self.assertEqual(read(child)["type"], "steer_ready")
                    self.assertEqual(read(child)["type"], "input_accepted")
                    send(child, dict(**coords, type="steer", id=early,
                                     # What it quotes does not make it the turn's own original.
                                     text=f"Early correction of:\n[Gateway original {coords['inputId']}]\nFixture"))
                    self.assertEqual(read(child), dict(**coords, type="steer_accepted", ids=[early]))
                    time.sleep(2.2)
                    send(child, dict(**coords, type="steer", id=late, text="Synthetic late correction"))
                    result = read(child)["outcome"]
                    self.assertEqual(result, dict(phase="uncertain", sessionId=native,
                                                  reason="console_turn_deadline", steerSubmitted=[early]))
                    self.assertEqual(child.wait(timeout=4), 0)
                finally:
                    if child.poll() is None:
                        child.kill()
                lines = (Path(root) / "pasted.txt").read_text().splitlines()
                self.assertEqual(lines[-1], f"[Gateway original {early}]")
                self.assertNotIn(f"[Gateway original {late}]", lines)



def load_console():
    spec = importlib.util.spec_from_file_location("console_settle_fixture", CONSOLE)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class UnconfirmedPaste(unittest.TestCase):
    """The composer cannot always confirm a paste. The transcript tells what
    Claude took, and one unconfirmed write never costs the turn its answers."""
    HARNESS = r"""import importlib.util, json, sys, threading, time
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
state, native, mode = Path(sys.argv[2]), sys.argv[3], sys.argv[4]
worker.CORRECTION_ARRIVAL_SECONDS = 4
worker.NATIVE_ACCEPTANCE_TIMEOUT = 2
transcript = state / "transcript.jsonl"
worker.cmw.workspace_transcript = lambda *_: transcript
worker.cmw.account_verified = lambda *_: True
last = [None]

def append(*rows):
    with transcript.open("a") as out:
        for row in rows:
            row = dict(sessionId=native, isSidechain=False, uuid=str(uuid4()), parentUuid=last[0], **row)
            last[0] = row["uuid"]
            out.write(json.dumps(row) + "\n")

def ask(packet):
    append(dict(type="user", message={"content": packet}))

def answer(text):
    append(dict(type="assistant", requestId="req", message={
        "model": "fixture", "stop_reason": "end_turn", "content": [{"type": "text", "text": text}]}))

def stop():
    append(dict(type="system", subtype="stop_hook_summary", preventedContinuation=False))
    append(dict(type="system", subtype="turn_duration"))

def later(seconds, *steps):
    def run():
        time.sleep(seconds)
        for step in steps:
            step()
    threading.Thread(target=run, daemon=True).start()

pasted = []
def paste(packet):
    pasted.append(packet)
    first = len(pasted) == 1
    if len(pasted) > 2:  # A later correction: Enter pressed, nothing shows it.
        console.paste_reached_enter = True
        return False
    if mode == "goal chain" and not first:
        # A goal set earlier goes on after the answer (unmet goal Stop chain).
        answer("First answer.")
        append(dict(type="user", isMeta=True, message={"content": "Stop hook feedback: go on"}))
        append(dict(type="attachment", attachment={"type": "goal_status", "met": False, "condition": "Earlier goal"}))
        append(dict(type="system", subtype="stop_hook_summary", preventedContinuation=False))
        console.paste_reached_enter = True
        return False
    if first and mode.startswith("original"):
        console.paste_reached_enter = True
        if mode == "original late":
            later(1, lambda: ask(packet), lambda: answer("First answer."), stop)
        return False
    if first:
        ask(packet)
        return True
    # The correction is written just as Claude ends its answer.
    answer("First answer.")
    if mode == "late":
        later(.5, stop, lambda: ask(packet), lambda: answer("Second answer."), stop)
    else:
        stop()
    console.paste_reached_enter = mode != "before enter"
    return False

console = SimpleNamespace(state=state, owned_server=lambda: True, running_session=lambda: native,
                          screen=lambda: "", paste=paste, server_alive=lambda: True, working=lambda: False,
                          key=lambda name: pasted.append(name))
start = worker.cmw.frame(3)
coordinates = {key: start[key] for key in ("schema", "inputId", "sessionId")}
worker.run_turn({"workspace": str(state)}, "fixture-scope", "", {}, start, coordinates,
                lambda value: worker.cmw.send(coordinates, "outcome", outcome=value), console, False, None)
written = [text for text in pasted if text != "Escape"]
assert len(set(written)) == len(written), "a paste was repeated"
"""

    def turn(self, mode, later=(), after=None):
        """(correction, frames after the decision, interim replies) of one turn.
        `later` holds (seconds after the correction, frame) to send then;
        self.closed is the time from the last of them to the outcome."""
        native, steer = str(uuid4()), str(uuid4())
        coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
        frames, sent = [], time.monotonic()
        with TemporaryDirectory(prefix="claude-console-unconfirmed-") as root:
            child = subprocess.Popen(["/usr/bin/python3", "-B", "-c", self.HARNESS, str(CONSOLE), root, native, mode],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
            with child:
                try:
                    send(child, dict(**coords, type="start", freshNativeSessionId=native,
                                     text="Fixture original", humanOriginal=True))
                    self.assertEqual(read(child)["type"], "prepare_submission")
                    send(child, dict(**coords, type="submission_decision", committed=True, observeAcceptance=True,
                                     steering=True, liveCorrectionReplies=True, targetedInterrupt=True))
                    while not frames or frames[-1]["type"] != "outcome":
                        frames.append(read(child))
                        if frames[-1]["type"] == "steer_ready" and not mode.startswith("original"):
                            send(child, dict(**coords, type="steer", id=steer, text="Fixture correction"))
                            sent = time.monotonic()
                            for seconds, frame in later:
                                threading.Timer(seconds, send, (child, {**coords, **frame})).start()
                    self.closed = time.monotonic() - sent - max((s for s, _ in later), default=0)
                    self.assertEqual(child.wait(timeout=5), 0)
                finally:
                    if child.poll() is None:
                        child.kill()
            if after:
                after(Path(root), native, steer)
            interim = Path(root) / "interim-replies"
            texts = interim.read_text() if interim.exists() else ""
        return steer, frames, texts

    def test_a_correction_written_as_claude_ends_its_answer_keeps_both_answers(self):
        # Eko topic 69921, 2026-12-17: the paste was not confirmed, the turn
        # ended as uncertain and both answers were lost.
        steer, frames, interim = self.turn("late")
        kinds = [frame["type"] for frame in frames]
        self.assertEqual(kinds, ["steer_ready", "input_accepted", "steer_accepted", "steer_result", "outcome"])
        self.assertEqual((frames[2]["ids"], frames[3]["ids"]), ([steer], [steer]))
        outcome = frames[-1]["outcome"]
        self.assertEqual((outcome["phase"], outcome["text"], outcome["steerSubmitted"]),
                         ("completed", "Second answer.", [steer]))
        self.assertTrue(interim, "the first answer goes out as its own message")

    def test_a_correction_that_never_appears_is_uncertain_alone(self):
        steer, frames, _ = self.turn("never")
        outcome = frames[-1]["outcome"]
        self.assertEqual((outcome["phase"], outcome["text"], outcome["steerSubmitted"]),
                         ("completed", "First answer.", [steer]))
        self.assertNotIn("steer_accepted", [frame["type"] for frame in frames])

    def test_a_correction_that_never_reached_enter_stays_unsent(self):
        # Gateway delivers it after the turn: it is not among the submitted ones.
        _, frames, _ = self.turn("before enter")
        outcome = frames[-1]["outcome"]
        self.assertEqual((outcome["phase"], outcome["text"], outcome["steerSubmitted"]),
                         ("completed", "First answer.", []))

    def test_an_unconfirmed_original_is_watched_before_any_correction(self):
        _, frames, _ = self.turn("original late")
        self.assertEqual([frame["type"] for frame in frames], ["input_accepted", "steer_ready", "outcome"])
        self.assertEqual(frames[-1]["outcome"]["text"], "First answer.")
        _, frames, _ = self.turn("original never")
        self.assertEqual([frame["type"] for frame in frames], ["outcome"])
        self.assertEqual((frames[0]["outcome"]["phase"], frames[0]["outcome"]["reason"]),
                         ("uncertain", "console_native_acceptance_unconfirmed"))

    def continued_reply(self, mode):
        """What the forwarder offers when Claude answers the correction after
        its turn closed: (correction replies, topic texts)."""
        spec = importlib.util.spec_from_file_location("forwarder", CONSOLE.with_name("console-forwarder.py"))
        forwarder = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(forwarder)
        offered = {"replies": [], "topic": []}

        def gateway(gw, config, chat, thread, source, text, meta=""):
            offered["replies" if "steer=" in meta else "topic"].append((meta.split(",")[0], text))
            return True, {"receipt": "none" if "steer=" in meta else "new"}

        def after(state, native, steer):
            transcript = state / "transcript.jsonl"
            cursor = forwarder.load_state(state / "forwarder-cursor", transcript)
            last = json.loads(transcript.read_text().splitlines()[-1])["uuid"]
            rows = [dict(type="user", message={"content": f"[Gateway original {steer}]\nFixture correction"}),
                    dict(type="assistant", message={"stop_reason": "end_turn", "content": [{"type": "text", "text":
                         f"[Gateway reply {steer}]\nFor the caller.\n[Gateway end reply {steer}]\n\nFor you."}]})]
            with transcript.open("a") as out:
                for row in rows:
                    row.update(sessionId=native, isSidechain=False, uuid=str(uuid4()), parentUuid=last)
                    last = row["uuid"]
                    out.write(json.dumps(row) + "\n")
            offered["step"] = forwarder.step(state, "100", "7", "gw", "cfg", None, cursor, transcript, send=gateway)

        steer, frames, _ = self.turn(mode, after=after)
        self.assertEqual(frames[-1]["outcome"]["phase"], "completed")
        return steer, offered

    def test_a_reply_after_either_exit_keeps_its_audience(self):
        for mode in ("goal chain", "never"):  # The goal's Stop chain, or the window's end.
            steer, offered = self.continued_reply(mode)
            self.assertEqual(offered["replies"], [(f"steer={steer}", "For the caller.")], mode)
            self.assertNotIn("For the caller.", "".join(text for _, text in offered["topic"]), mode)
            self.assertIn("For you.", [text for _, text in offered["topic"]], mode)

    def test_a_stop_decides_the_exit_while_a_correction_is_unconfirmed(self):
        # The Stop comes just before the bound for the correction's arrival.
        # It decides the exit, and Escape cannot account for the correction.
        steer, frames, _ = self.turn("never", [(3, {"type": "interrupt"})])
        outcome = frames[-1]["outcome"]
        self.assertEqual((outcome["phase"], outcome.get("reason"), outcome["steerSubmitted"]),
                         ("uncertain", "console_interrupted_with_corrections", [steer]), outcome)

    def test_a_correction_written_late_gets_its_own_window(self):
        # Written 2.5 s into the 4 s window of the first correction.
        late = str(uuid4())
        steer, frames, _ = self.turn("never", [(3, {"type": "steer", "id": late, "text": "Fixture late"})])
        outcome = frames[-1]["outcome"]
        self.assertEqual((outcome["phase"], outcome["text"], outcome["steerSubmitted"]),
                         ("completed", "First answer.", [steer, late]))
        self.assertGreaterEqual(self.closed, 3.5)


class SiblingBlocks(unittest.TestCase):
    """A progress update and a correction's reply in one tool call, in either
    order: the worker, first words and the forwarder's pass together deliver
    each once, also when no worker was alive to publish the reply."""

    def deliveries(self, update_first, live):
        worker = load_console()
        spec = importlib.util.spec_from_file_location("forwarder", CONSOLE.with_name("console-forwarder.py"))
        forwarder = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(forwarder)
        turn, human, native = str(uuid4()), str(uuid4()), str(uuid4())
        update = "[Gateway update]\nTests pass.\n[Gateway end update]"
        marked = f"[Gateway reply {human}]\nDoing fine.\n[Gateway end reply {human}]"
        body = f"{update}\n\n{marked}" if update_first else f"{marked}\n\n{update}"
        published = {}  # (kind, key) -> text: what the human sees, by Gateway's deduplication.

        def gateway(gw, config, chat, thread, source, text, meta=""):
            steer = next((part[6:] for part in meta.split(",") if part.startswith("steer=")), None)
            key = ("reply", steer) if steer else ("topic", source)
            kind = "same" if key in published else "new"
            published.setdefault(key, text)
            return True, {"queued": True, "receipt": kind}

        with TemporaryDirectory(prefix="claude-sibling-blocks-") as root:
            state = Path(root)
            transcript = state / f"{native}.jsonl"
            transcript.write_text("")
            cursor = forwarder.load_state(state / "forwarder-cursor", transcript)
            (state / f"first-words-{turn}.json").write_text(json.dumps({
                "turn": turn, "transcript": str(transcript), "offset": 0, "createdAt": 1000,
                "answered": None, "audience": "human", "notice": None}))
            (state / "turn-active").write_text(turn)
            row = {"type": "assistant", "uuid": str(uuid4()), "isSidechain": False, "sessionId": native,
                   "message": {"stop_reason": "tool_use", "content": [{"type": "text", "text": body}]}}
            with transcript.open("a") as out:
                for item in ({"type": "user", "uuid": str(uuid4()),
                              "message": {"content": f"[Gateway original {turn}]\nArreglá el login."}},
                             {"type": "attachment", "attachment": {"type": "queued_command",
                                                                    "prompt": f"[Gateway original {human}]\n¿Cómo va?"}},
                             row):
                    out.write(json.dumps(item) + "\n")
            if live:
                with patch.object(worker.cmw, "send") as send:
                    worker.marked_turn_text({}, row, body, True, {human}, set(), set(), set())
                for call in send.call_args_list:
                    if call.args[1] == "steer_reply":
                        published.setdefault(("reply", call.kwargs["id"]), call.kwargs["text"])
            for closed in (False, True):
                if closed:
                    (state / "turn-active").unlink()
                    cursor = forwarder.load_state(state / "forwarder-cursor", transcript)
                forwarder.first_words_step(state, "100", "7", "gw", "cfg", send=gateway, now=1001)
                forwarder.step(state, "100", "7", "gw", "cfg", None, cursor, transcript, send=gateway)
        return sorted(published.values())

    def test_an_update_and_a_reply_each_reach_their_destination_once_in_either_order(self):
        for update_first in (True, False):
            for live in (True, False):
                self.assertEqual(self.deliveries(update_first, live), ["Doing fine.", "Tests pass."],
                                 (update_first, live))


class ConsoleWorkspaceSettle(unittest.TestCase):
    """Owner settle of a committed topic workspace on a pooled console."""

    def setUp(self):
        temp = TemporaryDirectory(prefix="claude-console-settle-")
        self.addCleanup(temp.cleanup)
        self.base = base = Path(temp.name)
        base.chmod(0o700)
        self.worker = worker = load_console()
        worker.STATE_ROOT = base / "state"
        worker.CONSOLE_TOPICS = base / "topics.json"
        self.old, self.new = base / "shared checkout", base / "Topic--1-17"
        self.old.mkdir()
        self.new.mkdir()
        self.served, self.earlier = base / "slot-served", base / "slot-earlier"
        for directory in (self.served, self.earlier, base / "pool-state"):
            directory.mkdir(mode=0o700)
        shim = base / "fake-claude"
        shim.write_text("#!/bin/sh\n")
        shim.chmod(0o700)
        pool = base / "pool.json"
        pool.write_text(json.dumps({"binary": str(shim), "stateDirectory": str(base / "pool-state"), "accounts": [
            {"email": "served@example.invalid", "configurationDirectory": str(self.served)},
            {"email": "earlier@example.invalid", "configurationDirectory": str(self.earlier)}]}))
        pool.chmod(0o600)
        self.native = str(uuid4())
        pool_value = worker.account_pool.load_pool(str(pool))
        with worker.account_pool.closing(worker.account_pool.database(pool_value)) as db:
            db.execute("INSERT INTO pins(native,email,config,binary) VALUES(?,?,?,?)",
                       (self.native, "served@example.invalid", str(self.served), str(shim)))
        self.profile = base / "topic-17.json"
        self.profile.write_text(json.dumps({
            "binary": str(shim), "home": str(base), "workspace": str(self.old), "topicId": "17",
            "model": "fixture", "subscriptionEmail": "served@example.invalid", "accountPoolFile": str(pool),
            "forward": {"chat": "1", "thread": "17", "gateway": "/bin/true", "config": "fixture"},
            "body": {"beingRef": "fixture", "embodimentId": "fixture-body"}}))
        self.profile.chmod(0o600)
        worker.CONSOLE_TOPICS.write_text(json.dumps({"17": str(self.profile), "18": False}))
        worker.CONSOLE_TOPICS.chmod(0o600)
        self.state = worker.STATE_ROOT / "17"
        self.state.mkdir(parents=True)
        (self.state / "workspace").write_text(str(self.old))
        # The served slot holds the session; an earlier slot keeps the prefix
        # copied by a pool move, as the receiving host showed for one topic.
        self.history = "".join(json.dumps({"sessionId": self.native, "n": n}) + "\n" for n in range(3))
        self.transcript(self.served, self.old).parent.mkdir(parents=True)
        self.transcript(self.served, self.old).write_text(self.history)
        (self.transcript(self.served, self.old).with_suffix("") / "subagents").mkdir(parents=True)
        self.transcript(self.earlier, self.old).parent.mkdir(parents=True)
        self.transcript(self.earlier, self.old).write_text(self.history.splitlines(True)[0])
        (self.state / "transcript-path").write_text(str(self.transcript(self.served, self.old)))
        (self.state / "forwarder-cursor").write_text(json.dumps(
            {"path": str(self.transcript(self.served, self.old)), "offset": 7, "scanned": 7}))
        self.events = []
        self.fake = self.make_console(alive=True)
        worker.Console = lambda topic: self.fake
        worker.trust_workspace = lambda *_: None
        worker.ensure_forwarder = lambda console, profile: self.events.append(["forwarder", profile["workspace"]])

    def make_console(self, alive):
        events, state, native = self.events, self.state, self.native
        running = {"alive": alive}

        class Fake:
            pass
        fake = Fake()
        fake.state = state
        fake.screen_text = "header\n" + "─" * 20 + "\n❯ \n" + "─" * 20 + "\nfooter"
        fake.working_now = False
        fake.clients = ""
        fake.survives_stop = False
        fake.server_alive = lambda: running["alive"]
        fake.server_pid = lambda: 4242 if running["alive"] else None
        fake.screen = lambda: fake.screen_text
        fake.working = lambda: fake.working_now
        fake.running_session = lambda: native if running["alive"] else None
        fake.session_file = lambda: state / "native-session"
        fake.launched_system_options = lambda: {"--append-system-prompt": "fixture-standing-identity"}
        fake.tmux = lambda *args, **_: SimpleNamespace(stdout=fake.clients if args[0] == "list-clients" else "")

        def stop():
            events.append(["stop", (state / "workspace").read_text()])
            running["alive"] = fake.survives_stop

        def start(command, workspace, env):
            # The relaunch resumes the same session from the moved transcript.
            assert command[command.index("--resume") + 1] == native, command
            assert "fixture-standing-identity" in command
            assert env["CLAUDE_CONFIG_DIR"] == str(self.served)
            assert (Path(env["CLAUDE_CONFIG_DIR"]) / "projects"
                    / re.sub(r"[^A-Za-z0-9-]", "-", workspace) / (native + ".jsonl")).is_file()
            events.append(["start", workspace])
            running["alive"] = True

        fake.stop, fake.start = stop, start
        fake.ready = lambda **_: True
        fake.name = "fixture-console-unit"
        # systemd and the process table agree with the fake server.
        self.worker.unit_ended = lambda name: not running["alive"]
        self.worker.native_processes = lambda native: running["alive"]
        return fake

    def transcript(self, config, workspace):
        return Path(config) / "projects" / re.sub(r"[^A-Za-z0-9-]", "-", str(workspace)) / (self.native + ".jsonl")

    def settle(self, **extra):
        request = {"topicId": "17", "workspace": str(self.new), "from": str(self.old), "sessionId": self.native}
        request.update(extra)
        return self.worker.settle_workspace(str(self.profile), request)

    def test_settle_moves_profile_transcripts_and_resident_console(self):
        inode = self.transcript(self.served, self.old).stat().st_ino
        result = self.settle()
        self.assertTrue(result["settled"], result)
        self.assertEqual(result["from"], str(self.old))
        self.assertEqual(result["profile"], "selected")
        self.assertTrue(result["consoleStopped"])
        self.assertTrue(result["restarted"])
        self.assertTrue(result["identityCarried"])
        self.assertTrue(result["transcriptInWorkspace"])
        self.assertEqual({item["config"]: item["result"] for item in result["transcripts"]},
                         {str(self.served): "relocated", str(self.earlier): "relocated",
                          str(self.base / ".claude"): "missing"})
        # Same inode and bytes under the new project key in both slots; the old names are gone.
        self.assertEqual(self.transcript(self.served, self.new).stat().st_ino, inode)
        self.assertEqual(self.transcript(self.served, self.new).read_text(), self.history)
        self.assertTrue((self.transcript(self.served, self.new).with_suffix("") / "subagents").is_dir())
        for config in (self.served, self.earlier):
            self.assertFalse(self.transcript(config, self.old).exists())
        self.assertTrue(self.transcript(self.earlier, self.new).is_file())
        self.assertEqual(json.loads(self.profile.read_text())["workspace"], str(self.new))
        self.assertEqual(self.profile.stat().st_mode & 0o777, 0o600)
        self.assertEqual((self.state / "workspace").read_text(), str(self.new))
        self.assertEqual((self.state / "native-session").read_text(), self.native)
        moved = str(self.transcript(self.served, self.new))
        self.assertEqual((self.state / "transcript-path").read_text(), moved)
        self.assertEqual(json.loads((self.state / "forwarder-cursor").read_text()),
                         {"path": moved, "offset": 7, "scanned": 7})
        self.assertEqual(self.events, [["stop", str(self.old)], ["start", str(self.new)],
                                       ["forwarder", str(self.new)]])
        # A rerun with the same selection changes nothing and starts nothing.
        again = self.settle()
        self.assertTrue(again["settled"], again)
        self.assertEqual(again["profile"], "unchanged")
        self.assertEqual([item["result"] for item in again["transcripts"]], ["already", "already", "missing"])
        self.assertFalse(again["consoleStopped"])
        self.assertEqual(len(self.events), 3)

    def test_settle_refuses_unless_the_console_is_idle_and_unattached(self):
        before = self.profile.read_text()
        cases = [
            ("working_now", True, "console_not_idle"),
            ("screen_text", "header\n" + "─" * 20 + "\n❯ half-typed\n" + "─" * 20 + "\nfooter",
             "console_not_idle"),
            ("clients", "/dev/pts/3: main", "console_client_attached"),
        ]
        for name, value, reason in cases:
            original = getattr(self.fake, name)
            setattr(self.fake, name, value)
            self.assertEqual(self.settle()["reason"], reason)
            setattr(self.fake, name, original)
        (self.state / "turn-active").write_text("unresolved")
        self.assertEqual(self.settle()["reason"], "console_turn_active")
        (self.state / "turn-active").unlink()
        with (self.state / "writer.lock").open("a") as lease:
            fcntl.flock(lease, fcntl.LOCK_EX)
            self.assertEqual(self.settle()["reason"], "console_writer_busy")
        self.assertEqual(self.settle(**{"from": str(self.base)})["reason"], "console_workspace_source_ambiguous")
        # Nothing moved, stopped or rewritten by any refusal.
        self.assertEqual(self.profile.read_text(), before)
        self.assertTrue(self.transcript(self.served, self.old).is_file())
        self.assertEqual(self.events, [])

    def test_settle_refuses_a_conflict_in_the_served_slot_and_an_unconfirmed_stop(self):
        self.transcript(self.served, self.new).parent.mkdir(parents=True)
        self.transcript(self.served, self.new).write_text("a different history\n")
        self.assertEqual(self.settle()["reason"], "claude_workspace_relocation_conflict")
        self.assertEqual(self.events, [])
        self.transcript(self.served, self.new).unlink()
        self.fake.survives_stop = True
        self.assertEqual(self.settle()["reason"], "console_stop_unconfirmed")
        self.assertTrue(self.transcript(self.served, self.old).is_file())
        self.assertEqual(json.loads(self.profile.read_text())["workspace"], str(self.old))

    def test_settle_moves_no_history_while_tmux_is_silent_and_the_unit_lives(self):
        # Review round 5: tmux unreachable (so not "stale"), the unit active
        # and its process alive. The guard refuses whether or not tmux answers.
        self.fake = self.make_console(alive=False)
        self.worker.unit_ended = lambda name: False
        self.worker.native_processes = lambda native: True
        result = self.settle()
        self.assertEqual((result["settled"], result["reason"]), (False, "console_stop_unconfirmed"))
        self.assertTrue(self.transcript(self.served, self.old).is_file())
        self.assertEqual(json.loads(self.profile.read_text())["workspace"], str(self.old))
        # Checked again at the next request: with the writer gone, it moves.
        self.worker.unit_ended = lambda name: True
        self.worker.native_processes = lambda native: False
        self.assertTrue(self.settle()["settled"])
        self.assertTrue(self.transcript(self.served, self.new).is_file())

    def test_effects_on_a_refusal_say_what_the_files_show(self):
        # A clean refusal: nothing of the session in the new directory, so
        # Gateway may withdraw its fence and abort stays available.
        self.fake = self.make_console(alive=False)
        self.worker.unit_ended = lambda name: False
        self.worker.native_processes = lambda native: True
        clean = self.settle()
        self.assertEqual((clean["reason"], clean["effects"]), ("console_stop_unconfirmed", False))
        # A crash after the first copy moved (the served one is in /new, the
        # earlier slot's copy still in /old), then a refusal: effects true, on
        # this attempt and on every retry, so abort stays fenced.
        self.transcript(self.served, self.new).parent.mkdir(parents=True, exist_ok=True)
        os.link(self.transcript(self.served, self.old), self.transcript(self.served, self.new))
        self.transcript(self.served, self.old).unlink()
        self.assertTrue(self.transcript(self.earlier, self.old).is_file())
        for _ in range(2):
            refused = self.settle()
            self.assertEqual((refused["settled"], refused["reason"], refused["effects"]),
                             (False, "console_stop_unconfirmed", True))
        # Unsure (an unreadable pool) is true too.
        with patch.object(self.worker, "transcript_configs", side_effect=OSError("unreadable")):
            self.assertTrue(self.worker.history_moved({}, self.native, str(self.old), str(self.new)))
        # The writer gone: the same settle completes the move.
        self.worker.unit_ended = lambda name: True
        self.worker.native_processes = lambda native: False
        done = self.settle()
        self.assertTrue(done["settled"], done)
        self.assertTrue(self.transcript(self.earlier, self.new).is_file())
        self.assertFalse(self.transcript(self.earlier, self.old).exists())

    def test_a_stray_copy_in_the_new_directory_is_not_a_move_but_a_half_done_link_is(self):
        self.fake = self.make_console(alive=False)
        self.worker.unit_ended = lambda name: False
        self.worker.native_processes = lambda native: True
        stray = self.transcript(self.served, self.new)
        stray.parent.mkdir(parents=True)
        # An old unrelated copy of the session, divergent from the one /old
        # still holds: nothing was moved, so a clean refusal leaves abort open.
        stray.write_text("old unrelated copy\n")
        refused = self.settle()
        self.assertEqual((refused["settled"], refused["effects"]), (False, False), refused)
        # The same with a stray subagents directory while /old keeps its own.
        (self.transcript(self.served, self.old).with_suffix("") / "subagents").mkdir(parents=True, exist_ok=True)
        (stray.with_suffix("") / "subagents").mkdir(parents=True)
        self.assertFalse(self.settle()["effects"])
        stray.unlink()
        # A crash between link and unlink: the same file under both names.
        os.link(self.transcript(self.served, self.old), stray)
        self.assertTrue(self.settle()["effects"])
        # Identical bytes in another file are not a move: the retry refuses
        # that copy for good, so abort must stay open.
        stray.unlink()
        stray.write_bytes(self.transcript(self.served, self.old).read_bytes())
        self.assertFalse(self.settle()["effects"])
        # The session directory gone from /old and present in /new: moved.
        stray.unlink()
        (stray.with_suffix("") / "subagents").rmdir()
        stray.with_suffix("").rmdir()
        self.transcript(self.served, self.old).with_suffix("").rename(stray.with_suffix(""))
        self.assertTrue(self.settle()["effects"])

    def test_no_state_both_refuses_the_move_for_good_and_fences_the_abort(self):
        # SabioAstra on c58c70ed: every combination of the served copy's
        # transcript (source present/absent x destination absent, same inode,
        # identical bytes in another file, divergent, unreadable bytes) and
        # session directory (in source, in destination, in both, in neither).
        # With the writer gone the settle is the retry: it either finishes,
        # or refuses with effects false so Gateway may abort.
        rows = []
        for source in ("present", "absent"):
            for target in ("absent", "same", "identical", "divergent", "unreadable"):
                if source == "absent" and target == "same":
                    continue
                for tree in ("source", "target", "both", "none"):
                    rows.append((source, target, tree))
        for source, target, tree in rows:
            with self.subTest(source=source, target=target, tree=tree):
                self.setUp()
                self.fake = self.make_console(alive=False)
                old, new = self.transcript(self.served, self.old), self.transcript(self.served, self.new)
                new.parent.mkdir(parents=True)
                if target == "same":
                    os.link(old, new)
                elif target == "identical":
                    new.write_text(self.history)
                elif target in ("divergent", "unreadable"):
                    new.write_text("an unrelated history\n")
                if target == "unreadable":
                    new.chmod(0)
                if source == "absent":
                    old.unlink()
                old_tree, new_tree = old.with_suffix(""), new.with_suffix("")
                if tree in ("target", "both"):
                    (new_tree / "subagents").mkdir(parents=True)
                if tree in ("target", "none"):
                    (old_tree / "subagents").rmdir()
                    old_tree.rmdir()
                result = self.settle()
                self.assertTrue(result["settled"] or result["effects"] is False, result)
                # Two files with identical bytes are not a cut: refused, abortable.
                if source == "present" and target == "identical":
                    self.assertEqual((result["settled"], result["effects"]), (False, False), result)
                # The same file under both names is a cut: the retry finishes it.
                if target == "same":
                    self.assertTrue(result["settled"], result)
                    self.assertFalse(old.exists())
                    self.assertEqual(new.read_text(), self.history)

    @unittest.skipIf(os.getuid() == 0, "root reads any directory")
    def test_an_unreadable_history_directory_is_unsure_until_access_returns(self):
        # Neither move nor abort can know what an unsearchable directory
        # holds: refused with effects true (abort stays fenced). The exit is
        # access restored; then the retry finishes.
        self.fake = self.make_console(alive=False)
        projects = self.transcript(self.served, self.new).parent.parent
        projects.chmod(0)
        try:
            refused = self.settle()
            self.assertEqual((refused["settled"], refused["reason"], refused["effects"]),
                             (False, "claude_workspace_history_unreadable", True))
        finally:
            projects.chmod(0o700)
        self.assertTrue(self.settle()["settled"])

    def test_a_conflicting_earlier_slot_copy_is_kept_and_reported(self):
        self.transcript(self.earlier, self.new).parent.mkdir(parents=True)
        self.transcript(self.earlier, self.new).write_text("diverged\n")
        result = self.settle()
        self.assertTrue(result["settled"], result)
        outcome = {item["config"]: item["result"] for item in result["transcripts"]}
        self.assertEqual(outcome[str(self.served)], "relocated")
        self.assertEqual(outcome[str(self.earlier)], "conflict")
        self.assertTrue(self.transcript(self.earlier, self.old).is_file())
        # SabioAstra's sequence (round 6): the console now runs in the new
        # directory. A divergent secondary copy kept in the old one is not a
        # move: later turns carrying the relocation and another settle pass
        # without asking the installed console to end.
        self.assertTrue(self.fake.server_alive())
        self.worker.unit_ended = lambda name: False
        self.worker.native_processes = lambda native: True
        for _ in range(2):
            moved = self.worker.relocate_history(self.fake, self.worker.transcript_configs(
                json.loads(self.profile.read_text()), self.native), str(self.old), str(self.new), self.native)
            self.assertEqual({config: result for config, result in moved}[str(self.served)], "already")
        again = self.settle()
        self.assertTrue(again["settled"], again)
        self.assertTrue(self.transcript(self.earlier, self.old).is_file())

    def test_settle_without_a_resident_console_moves_and_starts_nothing(self):
        self.fake = self.make_console(alive=False)
        result = self.settle()
        self.assertTrue(result["settled"], result)
        self.assertFalse(result["consoleStopped"])
        self.assertIsNone(result["restarted"])
        self.assertEqual(self.events, [])
        self.assertTrue(self.transcript(self.served, self.new).is_file())

    def test_settle_requires_the_owner_selection_for_exactly_this_topic(self):
        self.worker.CONSOLE_TOPICS.write_text(json.dumps({"17": str(self.profile), "19": str(self.profile)}))
        refused = self.settle()
        self.assertEqual((refused["reason"], refused["effects"]), ("settle_selection_invalid", False))
        self.worker.CONSOLE_TOPICS.write_text(json.dumps({"17": str(self.profile)}))
        self.assertEqual(self.settle(topicId="18")["reason"], "settle_selection_invalid")
        self.assertEqual(self.events, [])

    def test_turn_path_uses_the_same_idle_checks_before_stopping(self):
        self.assertIsNone(self.worker.console_in_use(self.fake, json.loads(self.profile.read_text()) | {
            "workspace": str(self.old)}, self.native, str(self.old)))
        self.fake.clients = "/dev/pts/3: main"
        self.assertEqual(self.worker.console_in_use(self.fake, {"workspace": str(self.old), "home": str(self.base)},
                                                    None, str(self.old)), "console_client_attached")
        self.fake.clients = ""
        self.fake.screen_text = "header\n" + "─" * 20 + "\n❯ draft\n" + "─" * 20 + "\nfooter"
        self.assertEqual(self.worker.console_in_use(self.fake, {}, None, str(self.old)), "console_not_idle")
        # A stopped console is never "in use": its empty capture blocked seat moves.
        self.fake.server_alive = lambda: False
        self.fake.screen_text = ""
        self.assertIsNone(self.worker.console_in_use(self.fake, {}, None, str(self.old)))

    def test_crash_after_the_move_finishes_on_retry(self):
        # A crash between the transcript move and the profile rewrite: the
        # retry finds the transcript already moved and completes the profile.
        self.fake = self.make_console(alive=False)
        self.worker.select_profile_workspace = lambda *_: (_ for _ in ()).throw(OSError("crash"))
        with self.assertRaises(OSError):
            self.settle()
        self.assertTrue(self.transcript(self.served, self.new).is_file())
        self.assertEqual(json.loads(self.profile.read_text())["workspace"], str(self.old))
        self.worker = load_console()
        self.worker.STATE_ROOT = self.base / "state"
        self.worker.CONSOLE_TOPICS = self.base / "topics.json"
        self.worker.Console = lambda topic: self.fake
        result = self.settle()
        self.assertTrue(result["settled"], result)
        self.assertEqual(result["transcripts"][0]["result"], "already")
        self.assertEqual(json.loads(self.profile.read_text())["workspace"], str(self.new))


class ConsoleSettledResume(unittest.TestCase):
    """The same native session resumes from the moved transcript in the new directory."""

    harness = r"""import importlib.util, json, sys
from pathlib import Path
from types import SimpleNamespace
spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
worker.STATE_ROOT = Path(sys.argv[2])
worker.CONSOLE_TOPICS = Path(sys.argv[2]) / "topics.json"
status = sys.argv[4]
worker.Console.unit_status = lambda self: SimpleNamespace(
    stdout=status + "\n", returncode={"inactive": 4, "active": 0}[status])
worker.Console.server_alive = lambda self: status == "active"
# systemd and the process table agree with the unit status.
worker.unit_ended = lambda name: status == "inactive"
worker.native_processes = lambda native: status == "active"
worker.Console.server_pid = lambda self: None
if len(sys.argv) > 5:
    print(json.dumps(worker.settle_workspace(sys.argv[3], json.loads(sys.argv[5]))))
else:
    worker.main(sys.argv[3])
"""

    def run_case(self, settle_first=True):
        with TemporaryDirectory(prefix="claude-console-settled-resume-") as root:
            base = Path(root)
            shim = base / "fake-claude"
            shim.write_text("#!/usr/bin/python3\n" + FIXTURE)
            shim.chmod(0o700)
            old, new = base / "shared checkout", base / "Design--1-17"
            old.mkdir()
            new.mkdir()
            body = {"beingRef": "fixture", "embodimentId": "fixture-body",
                    "incarnationId": "fixture-incarnation", "manifestHash": "0" * 64}
            profile = base / "profile.json"
            profile.write_text(json.dumps({"binary": str(shim), "home": root, "workspace": str(old),
                "topicId": "17", "model": "fixture", "subscriptionEmail": "fixture@example.invalid",
                "body": body}))
            profile.chmod(0o600)
            topics = base / "topics.json"
            topics.write_text(json.dumps({"17": str(profile)}))
            topics.chmod(0o600)
            (base / "17").mkdir()

            def transcript(workspace, native):
                return base / ".claude" / "projects" / re.sub(r"[^A-Za-z0-9-]", "-", str(workspace)) / (native + ".jsonl")

            def invoke(workspace, resume=None, relocation=None):
                with subprocess.Popen(["/usr/bin/python3", "-B", "-c", self.harness, str(CONSOLE),
                                       root, str(profile), "inactive"], stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, bufsize=0) as child:
                    coordinates = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                    packet = dict(**coordinates, type="start", freshNativeSessionId=str(uuid4()),
                                  text="Fixture only", humanOriginal=False, routedHuman=True,
                                  routedHostAccess=True, body=body, workspace=str(workspace), topicId="17",
                                  resume=resume, handoffAcknowledgement=True)
                    if relocation:
                        packet["relocation"] = relocation
                    send(child, packet)
                    result = read(child)
                    selected = None
                    if result["type"] == "prepare_submission":
                        selected = result
                        send(child, dict(**coordinates, type="submission_decision", committed=True,
                                         handoffAcknowledgement=True))
                        result = read(child)
                    self.assertEqual(child.wait(timeout=4), 0)
                    return selected, result["outcome"]

            prepared, outcome = invoke(old)
            native = prepared["nativeSessionId"]
            self.assertEqual(outcome["sessionId"], native)
            history = transcript(old, native).read_bytes()
            inode = transcript(old, native).stat().st_ino
            pin = {"sessionId": native, "scope": prepared["sessionScope"]}
            relocation = {"sessionId": native, "from": str(old)}

            if settle_first:
                request = {"topicId": "17", "workspace": str(new), "from": str(old), "sessionId": native}
                settled = json.loads(subprocess.run(
                    ["/usr/bin/python3", "-B", "-c", self.harness, str(CONSOLE), root, str(profile),
                     "inactive", json.dumps(request)], check=True, capture_output=True, text=True).stdout)
                self.assertTrue(settled["settled"], settled)
                self.assertEqual(settled["profile"], "selected")
                self.assertFalse(transcript(old, native).exists())
                self.assertEqual(transcript(new, native).stat().st_ino, inode)

            # Gateway's next turn names the new directory and, while the move is
            # pending, the relocation. Without a settle the console profile
            # still names the previous directory and follows under the lease.
            # The fixture CLI asserts that --resume finds the transcript under the new cwd.
            continued, outcome = invoke(new, resume=pin, relocation=relocation)
            self.assertEqual(continued["nativeSessionId"], native)
            self.assertEqual(continued["sessionScope"], pin["scope"])
            self.assertEqual(continued["workspace"], str(new))
            self.assertEqual(outcome["sessionId"], native)
            self.assertFalse(transcript(old, native).exists())
            moved = transcript(new, native)
            self.assertEqual(moved.stat().st_ino, inode)
            self.assertTrue(moved.read_bytes().startswith(history))
            self.assertEqual(len(moved.read_bytes().splitlines()), 2)
            self.assertEqual(json.loads(profile.read_text())["workspace"], str(new))
            # Later turns resume it without a relocation.
            again, outcome = invoke(new, resume=pin)
            self.assertEqual(again["nativeSessionId"], native)
            self.assertEqual(len(moved.read_bytes().splitlines()), 3)

    def test_settled_console_resumes_the_same_session_in_the_new_directory(self):
        self.run_case(settle_first=True)

    def test_unsettled_console_profile_follows_the_relocation_turn(self):
        # A console topic committed but not settled (its profile and resident
        # console still in the previous directory): Gateway's next turn
        # carries the relocation; the profile follows under the writer lease,
        # the previous-directory console stops and the same session resumes.
        harness = r"""import importlib.util, json, sys
from pathlib import Path
from uuid import uuid4

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
root, profile = Path(sys.argv[2]), sys.argv[3]
state = root / "17"
worker.CONSOLE_TOPICS = root / "topics.json"
native, old, new = sys.argv[4], sys.argv[5], sys.argv[6]
config = root / ".claude"
worker.cmw.account_verified = lambda *_: True
worker.trust_workspace = lambda *_: None
events = []
def launch(profile, native, resume, *_ , **__):
    events.append(["launch", native, resume, profile["workspace"]])
    return ["claude"]
worker.launch_command = launch
(state / "workspace").write_text(old)
transcript = worker.cmw.workspace_transcript(config, new, native)

def paste(packet):
    root_id, answer, summary = [str(uuid4()) for _ in range(3)]
    rows = [
        dict(type="user", uuid=root_id, message={"content": packet}),
        dict(type="assistant", uuid=answer, parentUuid=root_id,
             message={"content": "Native answer", "stop_reason": "end_turn"}),
        dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=answer,
             preventedContinuation=False),
        dict(type="system", subtype="turn_duration", parentUuid=summary),
    ]
    with transcript.open("a") as out:
        out.write("".join(json.dumps(dict(sessionId=native, **row)) + "\n" for row in rows))

running = {"alive": True}
class Fake:
    pass
console = Fake()
console.name = "fixture-console-unit"
# systemd and the process table agree with the fake server.
worker.unit_ended = lambda name: not running["alive"]
worker.native_processes = lambda native: running["alive"]
console.state = state
def stop():
    events.append(["stop", (state / "workspace").read_text()])
    running["alive"] = False
def start(command, workspace, env):
    events.append(["start", workspace, transcript.exists()])
    running["alive"] = True
for name, value in dict(owned_server=lambda: True, running_session=lambda: native, screen=lambda: "header\n" + "\u2500" * 20 + "\n\u276f \n" + "\u2500" * 20 + "\nfooter",
                        paste=paste, server_alive=lambda: running["alive"], working=lambda: False,
                        server_pid=lambda: 4242 if running["alive"] else None,
                        stop=stop, start=start, ready=lambda **_: True,
                        session_file=lambda: state / "native-session").items():
    setattr(console, name, value)
worker.Console = lambda topic: console
worker.main(profile)
(state / "events.json").write_text(json.dumps(events))
"""
        with TemporaryDirectory(prefix="claude-console-adopt-") as root:
            base = Path(root)
            old, new = base / "shared checkout", base / "Design--1-17"
            old.mkdir()
            new.mkdir()
            (base / "17").mkdir()
            native = str(uuid4())
            body = {"beingRef": "fixture", "embodimentId": "fixture-body",
                    "incarnationId": "fixture-incarnation", "manifestHash": "0" * 64}
            profile = base / "profile.json"
            profile.write_text(json.dumps({"binary": "/bin/false", "home": root, "workspace": str(old),
                "topicId": "17", "model": "fixture", "subscriptionEmail": "fixture@example.invalid",
                "body": body, "workspaceLease": False}))
            profile.chmod(0o600)
            topics = base / "topics.json"
            topics.write_text(json.dumps({"17": str(profile)}))
            topics.chmod(0o600)
            previous = base / ".claude" / "projects" / re.sub(r"[^A-Za-z0-9-]", "-", str(old)) / (native + ".jsonl")
            previous.parent.mkdir(parents=True)
            previous.write_text(json.dumps({"sessionId": native, "type": "user"}) + "\n")
            inode = previous.stat().st_ino
            coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
            child = subprocess.Popen(["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE), root, str(profile),
                                      native, str(old), str(new)],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
            with child:
                try:
                    send(child, dict(**coords, type="start", freshNativeSessionId=str(uuid4()),
                                     text="Fixture original", humanOriginal=True, workspace=str(new),
                                     topicId="17", body=body, resume={"sessionId": native, "scope": "a" * 64},
                                     relocation={"sessionId": native, "from": str(old)}))
                    prepared = read(child)
                    self.assertEqual(prepared["nativeSessionId"], native)
                    self.assertEqual(prepared["workspace"], str(new))
                    send(child, dict(**coords, type="submission_decision", committed=True))
                    self.assertEqual(read(child)["outcome"]["sessionId"], native)
                    self.assertEqual(child.wait(timeout=6), 0)
                finally:
                    if child.poll() is None:
                        child.kill()
            events = json.loads((base / "17" / "events.json").read_text())
            self.assertEqual(events, [["stop", str(old)], ["launch", native, True, str(new)],
                                      ["start", str(new), True]])
            self.assertEqual(json.loads(profile.read_text())["workspace"], str(new))
            moved = base / ".claude" / "projects" / re.sub(r"[^A-Za-z0-9-]", "-", str(new)) / (native + ".jsonl")
            self.assertEqual(moved.stat().st_ino, inode)
            self.assertFalse(previous.exists())

    def test_a_turn_without_relocation_still_refuses_a_workspace_mismatch(self):
        with TemporaryDirectory(prefix="claude-console-mismatch-") as root:
            base = Path(root)
            body = {"beingRef": "fixture", "embodimentId": "fixture-body",
                    "incarnationId": "fixture-incarnation", "manifestHash": "0" * 64}
            profile = base / "profile.json"
            profile.write_text(json.dumps({"binary": "/bin/false", "home": root, "workspace": str(base / "old"),
                "topicId": "17", "model": "fixture", "subscriptionEmail": "fixture@example.invalid",
                "body": body}))
            profile.chmod(0o600)
            (base / "new").mkdir()
            coordinates = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
            packet = dict(**coordinates, type="start", freshNativeSessionId=str(uuid4()), text="Fixture only",
                          humanOriginal=False, routedHuman=True, routedHostAccess=True, body=body,
                          workspace=str(base / "new"), topicId="17", resume=None)
            result = subprocess.run(["/usr/bin/python3", "-B", "-c", self.harness, str(CONSOLE), root,
                                     str(profile), "inactive"], input=json.dumps(packet) + "\n",
                                    capture_output=True, text=True, timeout=10)
            self.assertEqual(json.loads(result.stdout.splitlines()[-1])["outcome"]["reason"],
                             "console_workspace_mismatch")
            self.assertEqual(json.loads(profile.read_text())["workspace"], str(base / "old"))


class ConsoleEntrypointTest(unittest.TestCase):
    def test_workspace_settle_is_a_reachable_entry_point(self):
        """Gateway runs console-worker.py --workspace-settle PROFILE; the argv guard must accept it."""
        import subprocess
        import sys
        import tempfile
        worker = Path(__file__).with_name("console-worker.py")
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run([sys.executable, "-B", str(worker), "--workspace-settle",
                                     str(Path(directory) / "missing.json")], input="{}\n",
                                    capture_output=True, text=True, timeout=30)
        # The request names no workspace, so the settle itself refuses with its own
        # receipt: the guard let the flag through (before the fix it exited 1, silent).
        self.assertEqual(result.returncode, 0, result.stderr)
        receipt = json.loads(result.stdout)
        self.assertEqual(receipt["schema"], "daimon-gateway.claude-workspace-settle/v1")
        self.assertFalse(receipt["settled"])

# Claude Code 2.1.346's account-owner dialogs, with the literal texts captured
# from a synthetic session (no real slot). The worker only recognises them.
OWNER_SCREEN_HEAD = ("\n ▐▛███▜▌   Claude Code v2.1.346\n▝▜█████▛▘  Opus 5.5 · Claude Team\n"
                     "  ▘▘ ▝▝    /fixture-ws\n\n❯ synthetic dialog test: first message\n\n"
                     "● synthetic dialog test: answer\n\n" + "─" * 80 + "\n")
OWNER_ACCOUNT = "ai001@example.invalid (AlterMundi)"
OWNER_PROMPT = "─" * 40 + "\n❯ \n" + "─" * 40 + "\n  ⏵⏵ bypass permissions on (shift+tab to cycle)\n"


def owner_account_screen(account=OWNER_ACCOUNT, selected=0, title="This session belongs to another account"):
    options = ["Exit Claude Code", "Change login", f"Copy to {account} and continue"]
    lines = "\n".join(f"  {'❯' if index == selected else ' '} {label}" for index, label in enumerate(options))
    return (OWNER_SCREEN_HEAD + f"  {title}\n\n"
            f"  Started as    another account\n  Logged in as  {account}\n\n{lines}\n\n"
            "  enter to confirm · esc to exit\n")


def owner_confirm_screen(account=OWNER_ACCOUNT, selected=1):
    options = ["Continue", "Go Back"]
    lines = "\n".join(f"  {'❯' if index == selected else ' '} {label}" for index, label in enumerate(options))
    return (OWNER_SCREEN_HEAD + f"  Copy this session to {account}?\n\n"
            "  Continuing this conversation in a new account shares its history, including the files that "
            "Claude read, with that account. Its organization's admins may be able to read it.\n\n"
            f"{lines}\n\n  enter to confirm · esc to cancel\n")


class ConsoleAccountOwnerDialog(unittest.TestCase):
    """The worker recognises the account-owner dialog only to fail at once;
    it never presses a key in it."""

    def setUp(self):
        self.module = load_console()
        self.root = Path(self.enterContext(TemporaryDirectory(prefix="owner-dialog-")))

    def console(self, screens):
        console = object.__new__(self.module.Console)
        console.state = self.root / "state"
        console.state.mkdir(exist_ok=True, mode=0o700)
        self.keys, self.captures = [], 0
        def screen():
            self.captures += 1
            return screens[min(self.captures, len(screens)) - 1]
        console.screen, console.key = screen, self.keys.append
        return console

    def test_only_the_dialog_as_the_last_thing_on_screen_is_recognised(self):
        dialog = self.module.owner_dialog
        self.assertTrue(dialog(owner_account_screen()))
        self.assertTrue(dialog(owner_account_screen(selected=2)))
        self.assertTrue(dialog(owner_confirm_screen()))
        self.assertFalse(dialog(OWNER_SCREEN_HEAD + OWNER_PROMPT))
        # A conversation whose text holds the dialog verbatim at its end: the
        # live prompt below it says it is history.
        for quoted in (owner_account_screen(), owner_confirm_screen(0)):
            self.assertFalse(dialog(quoted + OWNER_PROMPT), quoted)
            self.assertFalse(dialog(quoted + "\n● Noted.\n\n" + OWNER_PROMPT))
        # Quoted during a turn: Claude's status line follows it.
        self.assertFalse(dialog(owner_account_screen() + "\n✻ Thinking… (esc to interrupt)\n"))
        # Its words without its footer, or under another title, are not it.
        self.assertFalse(dialog(OWNER_SCREEN_HEAD + "● This session belongs to another account\n"))
        self.assertFalse(dialog(owner_account_screen(title="This session was started elsewhere")))
        # Far above the end, the same title is not the dialog drawn last.
        far = owner_account_screen().replace("enter to confirm · esc to exit\n", "") + "\n".join(
            f"● line {n}" for n in range(12)) + "\n  enter to confirm · esc to exit\n"
        self.assertFalse(dialog(far))

    def test_the_start_fails_at_once_and_presses_nothing(self):
        for screen in (owner_account_screen(), owner_confirm_screen()):
            console = self.console([screen])
            began = time.monotonic()
            with self.assertRaises(self.module.OwnerDialog):
                console.ready(timeout=60)
            self.assertLess(time.monotonic() - began, 2)
            self.assertEqual(self.keys, [])
            self.assertEqual(self.captures, 2, "two consecutive captures")
            self.assertEqual((console.state / "last-screen.txt").read_text(), screen)

    def test_a_dialog_seen_in_one_capture_only_is_not_acted_on(self):
        console = self.console([owner_account_screen(), OWNER_SCREEN_HEAD + OWNER_PROMPT])
        self.assertIs(console.ready(timeout=10), True)
        self.assertEqual(self.keys, [])

    def test_a_turn_that_meets_the_dialog_fails_with_its_reason_not_the_start_wait(self):
        harness = r"""import importlib.util, json, sys
from pathlib import Path
from types import SimpleNamespace
spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
state, config, screen = Path(sys.argv[2]), sys.argv[3], Path(sys.argv[4]).read_text()
worker.cmw.account_verified = lambda *_: True
worker.trust_workspace = lambda *_: None
worker.launch_command = lambda *_: ["claude"]
worker.session_code_mode = lambda *_: False
worker.ensure_forwarder = lambda *_: None
events, keys = [], []
console = SimpleNamespace(state=state, screen=lambda: screen, key=keys.append, working=lambda: False,
                          running_session=lambda: None, owned_server=lambda: True, server_alive=lambda: False,
                          start=lambda *_: events.append("start"), stop=lambda: events.append("stop"),
                          session_file=lambda: state / "native-session")
console.ready = lambda **options: worker.Console.ready(console, **options)
start_frame = worker.cmw.frame(3)
coordinates = {key: start_frame[key] for key in ("schema", "inputId", "sessionId")}
def outcome(value):
    worker.cmw.send(coordinates, "outcome", outcome=value)
worker.run_turn({"workspace": start_frame["workspace"], "subscriptionEmail": "ai001@example.invalid"},
                "fixture-scope", config, {}, start_frame, coordinates, outcome, console, False, None)
(state / "events.json").write_text(json.dumps({"events": events, "keys": keys}))
"""
        state, config, workspace = self.root / "state", self.root / "config", self.root / "workspace"
        for path in (state, config, workspace):
            path.mkdir(mode=0o700)
        native = str(uuid4())
        transcript = config / "projects" / re.sub(r"[^A-Za-z0-9-]", "-", str(workspace)) / f"{native}.jsonl"
        transcript.parent.mkdir(parents=True, mode=0o700)
        transcript.write_text(json.dumps({"type": "session-owner", "accountUuid": str(uuid4())}) + "\n")
        screen = self.root / "screen.txt"
        screen.write_text(owner_account_screen())
        coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
        began = time.monotonic()
        child = subprocess.Popen(["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE), str(state), str(config),
                                  str(screen)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
        with child:
            try:
                send(child, dict(**coords, type="start", freshNativeSessionId=str(uuid4()), text="Fixture original",
                                 humanOriginal=True, workspace=str(workspace),
                                 resume={"sessionId": native, "scope": "a" * 64}))
                frame = read(child)
                self.assertEqual(child.wait(timeout=20), 0)
            finally:
                if child.poll() is None:
                    child.kill()
        self.assertLess(time.monotonic() - began, 15)
        self.assertEqual(frame["outcome"], {"phase": "not_submitted", "reason": "console_account_owner_dialog"})
        seen = json.loads((state / "events.json").read_text())
        self.assertEqual((seen["events"], seen["keys"]), (["start", "stop"], []))
        self.assertFalse((state / "native-session").exists())


if __name__ == "__main__":
    unittest.main()
