#!/usr/bin/env python3
"""Verify the external Codex App Server and automatic attachment during Gateway restart."""
import json
import os
import shlex
import signal
import subprocess
import sys
import uuid
from http.server import ThreadingHTTPServer
from pathlib import Path
from threading import Event, Thread

from heartbeat_native_io import actual_rpc, strings
from resident_portable_native_io import LocalCompletion
from scripts.activity_indicator import Native
from warm_controller_io import Warm


ORIGINAL = "Verify the same native Codex turn across a Gateway restart."
ANSWER = "The original Codex turn finished once."


class Responses(LocalCompletion):
    def do_POST(self):
        try:
            assert self.path == "/v1/responses", self.path
            input_size = int(self.headers["Content-Length"])
            assert input_size <= 2 * 1024 * 1024
            request = json.loads(self.rfile.read(input_size))
            assert ORIGINAL in strings(request.get("input", []))
            self.server.attempts += 1
            self.server.entered.set()
            assert self.server.release.wait(80), "Gateway did not return before fixture expiration"
            response_id = "resp_fixture"
            packets = [
                {"type": "response.created", "response": {"id": response_id}},
                {"type": "response.output_item.done", "item": {"type": "message", "id": "msg_fixture",
                    "role": "assistant", "phase": "final_answer",
                    "content": [{"type": "output_text", "text": ANSWER}]}},
                {"type": "response.completed", "response": {"id": response_id, "usage": {
                    "input_tokens": 1, "output_tokens": 1, "total_tokens": 2}}},
            ]
            self.reply("text/event-stream", "".join(
                "event: " + packet["type"] + "\ndata: " + json.dumps(packet) + "\n\n"
                for packet in packets
            ).encode())
        except Exception as error:
            self.server.failure = error
            self.send_error(500)


def qualify(binary, codex, rollback=None):
    journey = Warm(binary)
    provider = ThreadingHTTPServer(("127.0.0.1", 0), Responses)
    provider.release, provider.entered = Event(), Event()
    provider.attempts, provider.failure = 0, None
    server = Thread(target=provider.serve_forever, daemon=True)
    server.start()
    native_home = journey.root / "core"
    native_home.mkdir(mode=0o700)
    native_socket = native_home / "app-server.sock"
    unit = "daimon-codex-resident-test-" + uuid.uuid4().hex
    home_config = native_home / "config.toml"
    home_config.write_text(f'''
model="mock-model"
model_provider="fixture"
approval_policy="never"
sandbox_mode="read-only"
[features]
plugins=false
enable_request_compression=false
[model_providers.fixture]
name="Disposable Responses fixture"
base_url="http://127.0.0.1:{provider.server_port}/v1"
wire_api="responses"
request_max_retries=0
stream_max_retries=0
requires_openai_auth=false
supports_websockets=false
''')
    proxy = journey.root / "codex"
    proxy.write_text("#!/bin/sh\n"
                     + 'if [ "$1 $2" = "login status" ]; then echo "Logged in using synthetic local auth"; exit 0; fi\n'
                     + 'test "$1 $2" = "app-server proxy" || exit 7\n'
                     + "export CODEX_HOME=" + shlex.quote(str(native_home)) + "\n"
                     + "exec " + shlex.quote(codex) + " app-server proxy --sock "
                     + shlex.quote(str(native_socket)) + "\n")
    journey.config.write_text(journey.config.read_text().replace(
        'default_model="fixture-model"', 'default_model="mock-model"'
    ))
    reader = observer = None
    try:
        launch = subprocess.run([
            "systemd-run", "--user", "--collect", "--unit=" + unit,
            "--property=RuntimeMaxSec=150",
            "--setenv=HOME=" + str(journey.root), "--setenv=CODEX_HOME=" + str(native_home),
            "--working-directory=" + str(journey.root),
            codex, "app-server", "--listen", "unix://" + str(native_socket),
        ], capture_output=True, text=True, timeout=10)
        assert launch.returncode == 0, launch.stderr
        journey.wait(native_socket.is_socket)
        def worker_pid():
            return int(subprocess.check_output(
                ["systemctl", "--user", "show", unit, "--property=MainPID", "--value"], text=True, timeout=5,
            ))

        native_pid = worker_pid()
        assert native_pid > 0
        cgroup = Path(f"/proc/{native_pid}/cgroup").read_text()
        reader = Native(str(proxy))
        journey.start()
        journey.wait_control_socket(journey.socket)
        original = journey.admit(ORIGINAL, topic=7)
        if not provider.entered.wait(18):
            journal = subprocess.run(["journalctl", "--user", "-u", unit, "-n", "12", "--no-pager"],
                                     capture_output=True, text=True, timeout=8)
            raise AssertionError((provider.failure, journey.row("SELECT status FROM turns"),
                                  [m.get("text") for m, _ in journey.messages][-4:], journal.stdout[-2000:]))
        [(native,)] = journey.row("SELECT codex_thread_id FROM sessions WHERE thread_id=7")

        def turns():
            return actual_rpc(reader, "thread/read", {"threadId": native, "includeTurns": True})["thread"]["turns"]

        [(physical, status)] = [(turn["id"], turn["status"]) for turn in turns()]
        assert status == "inProgress"
        observer_state = journey.root / "activity"
        activity_log = (journey.root / "activity.log").open("w")
        try:
            observer = subprocess.Popen([
                sys.executable, "-B", str(Path(__file__).resolve().parents[1] / "scripts/activity_indicator.py"),
                "--config", str(journey.config), "--state-dir", str(observer_state),
                "--retain-projections",
            ], env={**os.environ, "CODEX_HOME": str(native_home), "HOME": str(journey.root)},
                stdout=activity_log, stderr=activity_log)
        finally:
            activity_log.close()

        def activity_observed_after(since):
            if observer.poll() is not None:
                raise AssertionError((journey.root / "activity.log").read_text()[-1600:])
            health = observer_state / "health.json"
            if not health.exists():
                return False
            value = json.loads(health.read_text())
            return value.get("connected") and value["updated_at"] > since

        journey.wait(lambda: activity_observed_after(0), seconds=10)
        prior_health = json.loads((observer_state / "health.json").read_text())["updated_at"]
        observer_pid = observer.pid
        assert cgroup != Path(f"/proc/{journey.process.pid}/cgroup").read_text()
        replacements = [rollback, binary] if rollback is not None else [binary]
        for replacement in replacements:
            predecessor = journey.process.pid
            journey.stop()
            assert [(turn["id"], turn["status"]) for turn in turns()] == [(physical, "inProgress")]
            [(last_local,)] = journey.row("SELECT MAX(id) FROM turns")
            journey.binary = replacement
            journey.start()
            journey.wait_control_socket(journey.socket)
            assert journey.process.pid != predecessor and worker_pid() == native_pid
            # The legacy rollback can recover on its periodic observation pass.
            # The candidate must attach before that pass and without an owner command.
            deadline = 45 if replacement == rollback else 15
            journey.wait(lambda: journey.row(
                "SELECT count(*) FROM turns t JOIN bot_state b ON b.key='collector_attachment:'||t.id "
                "WHERE t.id>? AND json_extract(b.value,'$.native_turn')=?", (last_local, physical),
            ) == [(1,)], seconds=deadline)
        provider.release.set()
        journey.wait(lambda: provider.failure or journey.has(ANSWER, 7), seconds=20)
        assert provider.failure is None, provider.failure
        assert provider.attempts == 1
        journey.wait(lambda: [(turn["id"], turn["status"]) for turn in turns()] ==
                     [(physical, "completed")], seconds=8)
        journey.wait(lambda: activity_observed_after(prior_health), seconds=12)
        assert observer.pid == observer_pid
        assert sum(ANSWER in message["text"] for message, _ in journey.messages) == 1
        receipt = journey.row("SELECT i.status,n.native_turn,t.status,c.phase,c.first_turn "
                              "FROM incoming_updates i JOIN turns t ON t.id=i.turn_id "
                              "LEFT JOIN native_input_receipts n ON n.update_id=i.update_id "
                              "LEFT JOIN native_collections c ON c.local_turn=t.id WHERE i.update_id=?",
                              (original,))
        assert receipt == [("settled", physical, "completed", "transferred", physical)], receipt
        print("PASS real Codex App Server survived Gateway restart and reattached one physical turn")
        print("PASS the same Activity observer published a fresh connected readback after replacement")
    finally:
        provider.release.set()
        try:
            if observer is not None and observer.poll() is None:
                observer.send_signal(signal.SIGTERM)
                observer.wait(timeout=10)
            if reader is not None:
                reader.close()
            journey.stop()
            subprocess.run(["systemctl", "--user", "stop", unit], capture_output=True, timeout=10)
        finally:
            journey.close()
            provider.shutdown()
            provider.server_close()
            server.join(timeout=5)


if __name__ == "__main__":
    binary, codex = sys.argv[1:]
    rollback = os.environ.get("FOREGROUND_TEST_RESIDENT_ROLLBACK")
    qualify(str(Path(binary).resolve()), os.path.abspath(codex),
            str(Path(rollback).resolve()) if rollback else None)
