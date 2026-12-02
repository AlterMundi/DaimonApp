#!/usr/bin/env python3
"""Qualify long literal goal commands against an installed Claude CLI."""
import argparse
import importlib.util
import json
import socket
import tempfile
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Event, Thread

spec = importlib.util.spec_from_file_location("console_worker", Path(__file__).with_name("console-worker.py"))
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)


def require_observation(check, failure, seconds=12):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return
        time.sleep(.2)
    raise AssertionError(failure)


def qualify_active_clear(binary):
    received = Event()
    release = Event()

    class IsolatedProvider(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if not self.path.startswith("/v1/messages") or not body.get("stream"):
                self.send_error(404)
                return
            message = {
                "id": "msg_isolated_goal", "type": "message", "role": "assistant",
                "model": body["model"], "content": [], "stop_reason": None, "stop_sequence": None,
                "usage": {"input_tokens": 1, "output_tokens": 0},
            }
            events = [
                ("message_start", {"message": message}),
                ("content_block_start", {"index": 0, "content_block": {"type": "text", "text": ""}}),
                ("content_block_delta", {"index": 0, "delta": {"type": "text_delta", "text": "Fixture done."}}),
                ("content_block_stop", {"index": 0}),
                ("message_delta", {"delta": {"stop_reason": "end_turn", "stop_sequence": None},
                                   "usage": {"output_tokens": 4}}),
                ("message_stop", {}),
            ]
            encoded = [f"event: {kind}\ndata: {json.dumps(dict(type=kind, **payload))}\n\n".encode()
                       for kind, payload in events]
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(sum(map(len, encoded))))
            self.end_headers()
            self.wfile.write(b"".join(encoded[:3]))
            self.wfile.flush()
            received.set()
            if release.wait(20):
                self.wfile.write(b"".join(encoded[3:]))

    with tempfile.TemporaryDirectory(prefix="claude-console-active-goal-") as home, \
            ThreadingHTTPServer(("127.0.0.1", 0), IsolatedProvider) as provider:
        server = Thread(target=provider.serve_forever, daemon=True)
        server.start()
        root = Path(home)
        worker.STATE_ROOT = root / "state"
        (root / ".claude.json").write_text(json.dumps({
            "hasCompletedOnboarding": True, "numStartups": 12,
            "projects": {home: {"hasTrustDialogAccepted": True}},
            "customApiKeyResponses": {"approved": ["fixture-key"]},
        }))
        native = str(uuid.uuid4())
        console = worker.Console(f"fixture-active-{uuid.uuid4().hex[:12]}")
        env = {
            "HOME": home, "PATH": "/usr/bin:/bin", "TERM": "xterm-256color",
            "ANTHROPIC_API_KEY": "fixture-key",
            "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{provider.server_port}",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_AUTOUPDATER": "1",
            "CLAUDE_CODE_EXPERIMENTAL_CODE_MODE": "0",
        }
        try:
            settings = console.state / "settings.json"
            settings.write_text(json.dumps(worker.hooks_settings(console.state)))
            console.start([str(binary), "--permission-mode", "plan", "--session-id", native,
                           "--settings", str(settings)], home, env)
            console.ready(timeout=12)
            console.session_file().write_text(native)
            pid = console.server_pid()
            condition = "Keep going until the isolated test releases the provider"
            console.command("/goal " + condition)
            transcript = worker.cmw.workspace_transcript(str(root / ".claude"), home, native)
            journal = worker.Journal(transcript)
            require_observation(
                lambda: any(worker.native_goal_set(row, native, condition) for row in journal.poll()),
                "Claude did not set the selected goal",
            )
            if not received.wait(2):
                console.paste("Begin the isolated fixture work now.")
            assert received.wait(12), "Claude did not enter the held provider turn"
            require_observation(console.working, "Claude did not display its held active turn")
            assert "Goal cleared" not in console.screen()
            prior = worker.Journal(transcript)
            console.command("/goal clear")
            require_observation(lambda: "Goal cleared" in console.screen(),
                                "Claude did not confirm goal clear while its provider turn was held", seconds=7)
            assert not release.is_set() and console.running_session() == native
            require_observation(
                lambda: any(worker.native_goal_cleared(row, native, condition) for row in prior.poll()),
                "The live clear lacks its exact native sentinel",
            )
            assert not release.is_set()
            release.set()
            require_observation(
                lambda: any(row.get("type") == "assistant" and worker.text_of(row).strip() == "Fixture done."
                            and (row.get("message") or {}).get("stop_reason") == "end_turn"
                            for row in prior.poll()),
                "The original provider turn did not record its exact final answer after clear",
            )
            require_observation(lambda: not console.working(), "Claude remained busy after the provider replied")
            answer = next(row for row in prior.rows
                          if row.get("type") == "assistant" and worker.text_of(row).strip() == "Fixture done."
                          and (row.get("message") or {}).get("stop_reason") == "end_turn")

            def settled_reply():
                prior.poll()
                snapshots = {row.get("uuid") for row in prior.rows
                             if row.get("type") == "attachment" and row.get("parentUuid") == answer["uuid"]
                             and (row.get("attachment") or {}).get("type") == "prompt_snapshot"}
                summaries = {row.get("uuid") for row in prior.rows
                             if row.get("type") == "system" and row.get("subtype") == "stop_hook_summary"
                             and row.get("parentUuid") in {answer["uuid"], *snapshots}
                             and row.get("preventedContinuation") is False}
                return any(row.get("type") == "system" and row.get("subtype") == "turn_duration"
                           and row.get("parentUuid") in summaries for row in prior.rows)

            require_observation(settled_reply, "The cleared goal's final reply lacks the worker's terminal chain")
            assert console.server_pid() == pid and console.running_session() == native
            console.command("/goal")
            require_observation(lambda: "No goal set" in console.screen(),
                                "The paused condition unexpectedly stayed active")
            print("PASS the ordinary console clears the goal while the original provider turn is still held")
        finally:
            release.set()
            console.stop()
            console.clear_stale_socket()
            provider.shutdown()
            server.join(timeout=3)


def qualify(binary):
    # Keep the refused loopback address reserved for the test. No real provider
    # sees the synthetic credential or receives the goal's follow-up inference.
    with tempfile.TemporaryDirectory(prefix="claude-console-native-") as home, \
            socket.socket() as offline:
        offline.bind(("127.0.0.1", 0))
        root = Path(home)
        worker.STATE_ROOT = root / "state"
        (root / ".claude.json").write_text(json.dumps({
            "hasCompletedOnboarding": True,
            "numStartups": 12,
            "projects": {home: {"hasTrustDialogAccepted": True}},
            "customApiKeyResponses": {"approved": ["fixture-key"]},
        }))
        native = str(uuid.uuid4())
        topic = f"fixture-goal-{uuid.uuid4().hex[:12]}"
        console = worker.Console(topic)
        env = {
            "HOME": home, "PATH": "/usr/bin:/bin", "TERM": "xterm-256color",
            "ANTHROPIC_API_KEY": "fixture-key",
            "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{offline.getsockname()[1]}",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_AUTOUPDATER": "1",
        }
        # Reproduce the original startup path with an actual stale Unix socket.
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as stale:
            stale.bind(str(console.socket))
        try:
            console.start([str(binary), "--permission-mode", "plan", "--session-id", native], home, env)
            console.ready(timeout=12)
            pid = console.server_pid()
            assert pid and console.owned_server()
            console.session_file().write_text(native)

            console.command("/goal")
            require_observation(lambda: "No goal set" in console.screen(), "Native status did not run")
            # The console worker also dismisses the status panel before
            # returning a local command's screen-only result.
            console.key("Escape")
            require_observation(lambda: "Esc to close" not in console.screen() and "❯" in console.screen(),
                                "Native input did not reopen after status")
            subsequent = worker.Console(topic)
            assert subsequent.running_session() == native and subsequent.server_pid() == pid
            assert subsequent.owned_server()

            condition = " ".join(["keep this isolated fixture in plan mode"] * 62)
            subsequent.command("/goal " + condition)
            transcript = worker.cmw.workspace_transcript(str(root / ".claude"), home, native)
            journal = worker.Journal(transcript)
            journal.offset = 0
            require_observation(
                lambda: any(worker.native_goal_set(row, native, condition) for row in journal.poll()),
                "The long command did not produce an exact native goal receipt",
            )
            assert console.owned_server() and console.server_pid() == pid

            # Claude's literal "pause" would set a new goal. Gateway needs
            # a confirmed clear followed by a restore of the original condition.
            subsequent.command("/goal clear")
            require_observation(lambda: "Goal cleared" in subsequent.screen(),
                                "Native clear did not acknowledge the selected goal")
            subsequent.command("/goal")
            require_observation(lambda: "No goal set" in subsequent.screen(),
                                "Goal status still shows an active condition after clear")
            subsequent.key("Escape")
            require_observation(lambda: "Esc to close" not in subsequent.screen() and "❯" in subsequent.screen(),
                                "Native input did not reopen for goal restore")
            journal.offset = transcript.stat().st_size
            subsequent.command("/goal " + condition)
            require_observation(
                lambda: any(worker.native_goal_set(row, native, condition) for row in journal.poll()),
                "Goal restore did not produce a fresh receipt for the original condition",
            )
            assert subsequent.running_session() == native and subsequent.server_pid() == pid
            print("PASS native clear and exact goal restore in the same console and session")
        finally:
            console.stop()
            console.clear_stale_socket()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("claude", type=Path)
    parser.add_argument("--active-clear", action="store_true")
    args = parser.parse_args()
    (qualify_active_clear if args.active_clear else qualify)(args.claude.resolve(strict=True))
