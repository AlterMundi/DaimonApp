#!/usr/bin/env python3
"""Qualify long literal goal commands against an installed Claude CLI."""
import argparse
import importlib.util
import json
import socket
import tempfile
import time
import uuid
from pathlib import Path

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
    qualify(parser.parse_args().claude.resolve(strict=True))
