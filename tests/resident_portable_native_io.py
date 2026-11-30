#!/usr/bin/env python3
"""Restart Gateway during installed ACP and MSP turns using loopback providers."""
import json
import os
import pathlib
import shlex
import sqlite3
import subprocess
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Event, Thread
from uuid import UUID

from antigravity_foreground_io import BEING, BODY, MANIFEST, ROOT, host_cli
from warm_controller_io import Warm


ORIGINAL = "Hold this synthetic ACP answer across a Gateway restart."
ANSWER = "The original ACP turn finished once."


class LocalCompletion(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, content_type, body):
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.reply("application/json", b'{"object":"list","data":[{"id":"fixture","object":"model"}]}')

    def do_POST(self):
        try:
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if self.path == "/v1/responses/input_tokens":
                self.reply("application/json", b'{"object":"response.input_tokens","input_tokens":12}')
                return
            assert self.path == "/v1/chat/completions", self.path
            if any(ORIGINAL in json.dumps(item) for item in request["messages"]):
                content = request["messages"][-1]["content"]
                try:
                    title = json.loads(content) if isinstance(content, str) else {}
                except ValueError:
                    title = {}
                if isinstance(title, dict) and title.get("userInputs") == [ORIGINAL] and title.get("finalReply") == ANSWER:
                    self.server.title_requests += 1
                else:
                    self.server.originals += 1
                    self.server.entered.set()
                    assert self.server.release.wait(25), "The test did not release the native request"
            root = {"id": "fixture", "created": 1, "model": "fixture"}
            if request.get("stream"):
                root["object"] = "chat.completion.chunk"
                start = {**root, "choices": [{"index": 0, "finish_reason": None,
                                              "delta": {"role": "assistant", "content": ANSWER}}]}
                end = {**root, "choices": [{"index": 0, "finish_reason": "stop", "delta": {}}]}
                self.reply("text/event-stream", (f"data: {json.dumps(start)}\n\ndata: {json.dumps(end)}\n\n"
                                                 "data: [DONE]\n\n").encode())
            else:
                root.update(object="chat.completion", choices=[{"index": 0, "finish_reason": "stop",
                            "message": {"role": "assistant", "content": ANSWER}}])
                self.reply("application/json", json.dumps(root).encode())
        except Exception as error:
            self.server.failure = error
            self.send_error(500)


class GeminiCompletion(LocalCompletion):
    model = "gemini-4-neon"

    def do_GET(self):
        record = {
            "name": f"models/{self.model}",
            "displayName": "Fixture Gemini Flash",
            "supportedGenerationMethods": ["generateContent"],
            "inputTokenLimit": 128000, "outputTokenLimit": 8192,
        }
        response = {"models": [record]} if self.path.split("?")[0].endswith("/models") else record
        self.reply("application/json", json.dumps(response).encode())

    def do_POST(self):
        try:
            body = self.rfile.read(int(self.headers["Content-Length"]))
            if ":countTokens" in self.path:
                self.reply("application/json", b'{"totalTokens":6}')
                return
            assert ":streamGenerateContent" in self.path or ":generateContent" in self.path, self.path
            if ORIGINAL.encode() in body:
                request = json.loads(body)
                if any(part.get("text", "").startswith("You are a conversation title generator.")
                       for part in request.get("systemInstruction", {}).get("parts", [])):
                    self.server.title_requests += 1
                else:
                    self.server.originals += 1
                    self.server.entered.set()
                    assert self.server.release.wait(25)
            result = {"candidates": [{"content": {"role": "model", "parts": [{"text": ANSWER}]},
                                      "finishReason": "STOP", "index": 0}],
                      "usageMetadata": {"promptTokenCount": 6, "candidatesTokenCount": 7,
                                        "totalTokenCount": 13},
                      "modelVersion": self.model}
            if ":streamGenerateContent" in self.path:
                self.reply("text/event-stream", ("data: " + json.dumps(result) + "\n\n").encode())
            else:
                self.reply("application/json", json.dumps(result).encode())
        except Exception as error:
            self.server.failure = error
            self.send_error(500)


class MuseCompletion(LocalCompletion):
    # The Muse 1.4 SDK quickstart's configured-provider boundary, with the
    # final event held until the same native command has survived replacement.
    def do_GET(self):
        if not self.path.endswith("/muse-code/models"):
            self.send_error(404)
            return
        self.reply("application/json", json.dumps({"object": "list", "data": [{
            "id": "fixture", "object": "model", "metadata": {"muse-code": {
                "release_date": "2026-01-01", "is_hidden": False,
                "limit": {"context": 1_000_000, "output": 1024},
            }},
        }]}).encode())

    def do_POST(self):
        try:
            assert self.path.endswith("/responses"), self.path
            body = self.rfile.read(int(self.headers["Content-Length"]))
            request = json.loads(body)
            original = ORIGINAL.encode() in body
            reminder = (
                str(request.get("instructions", "")).startswith("You are a goal reminder:")
                and any(tool.get("name") == "muse" for tool in request.get("tools", []))
            )
            if original and reminder:
                self.server.reminder_requests += 1
            response = {"id": "resp_fixture", "object": "response", "model": "fixture", "output": []}

            def event(packet):
                self.wfile.write(("data: " + json.dumps(packet) + "\n\n").encode())
                self.wfile.flush()

            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            event({"type": "response.created", "sequence_number": 1,
                   "response": {**response, "status": "in_progress"}})
            event({"type": "response.output_text.delta", "sequence_number": 2,
                   "output_index": 0, "item_id": "msg_fixture", "content_index": 0, "delta": ANSWER})
            if original and not reminder:
                self.server.originals += 1
                self.server.entered.set()
                assert self.server.release.wait(25)
            event({"type": "response.completed", "sequence_number": 3,
                   "response": {**response, "status": "completed",
                                "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}}})
        except Exception as error:
            self.server.failure = error


def configure_muse_profile(state, wrapper, endpoint):
    config = state / ".config" / "muse"
    config.mkdir(parents=True, mode=0o700)
    settings = config / "settings.json"
    settings.write_text(json.dumps({"schema_version": 1, "endpoint_transport": {
        "base_url": endpoint, "auth": "bearer",
    }}))
    settings.chmod(0o600)
    credential = config / "auth.json"
    credential.write_text(json.dumps({"schema_version": 1, "providers": {
        "meta": {"api_key": "fixture-only"},
    }}))
    credential.chmod(0o600)
    return {"binary": str(wrapper), "home": str(state), "provider": "echo", "model": None}


def configure(journey, harness, native, endpoint):
    node = pathlib.Path(os.environ.get("RESIDENT_ACP_TEST_NODE", "/usr/bin/node")).absolute()
    root = journey.root
    state = root / "native-home"
    state.mkdir(mode=0o700)
    directory = root / "resident"
    directory.mkdir(mode=0o700)
    guide = root / "fixture-guidance.md"
    guide.write_text("Complete the isolated synthetic task.\n")
    guide.chmod(0o600)
    wrapper = root / "native-cli"
    status = root / "matrix-status.py"
    status_doc = root / "matrix-status.json"
    host_cli(status)
    status_doc.write_text(json.dumps({"being": BEING, "body": BODY, "manifest": MANIFEST}))
    profile = {
        "body": {"beingRef": BEING, "embodimentId": BODY, "manifestHash": MANIFEST,
                 "incarnationId": "fixture-incarnation"},
        "binary": str(wrapper), "cwd": str(root), "stateRoot": str(state),
        "bodyGuidanceFile": str(guide),
        "matrixStatusCommand": ["/usr/bin/python3", str(status), str(status_doc)],
    }
    lines = ["#!/bin/sh"]
    if harness == "antigravity":
        # Official API-key authentication with a private Gemini-compatible
        # endpoint. The test HOME never accesses the user's sign-in.
        for name, settings in (
            ("antigravity-cli", {"modelProvider": "gemini"}),
            ("antigravity-acp", {"auth": {"type": "gemini-api-key"}}),
        ):
            config = state / ".gemini" / name
            config.mkdir(parents=True, mode=0o700)
            (config / "settings.json").write_text(json.dumps(settings))
        profile.pop("stateRoot")
        profile.pop("bodyGuidanceFile")
        profile.update(adapter="agy", home=str(state), model=GeminiCompletion.model, effort="high")
        lines.extend([
            "export GEMINI_API_KEY=fixture-only",
            "export GOOGLE_GEMINI_BASE_URL=" + shlex.quote(endpoint),
        ])
    elif harness == "muse":
        profile = configure_muse_profile(state, wrapper, endpoint)
        # Use the non-subscription qualification profile. A disposable CLI
        # wrapper redirects only this test to the SDK's loopback provider.
        lines.extend([
            'test "$1 $2 $3" = "serve --provider echo" || exit 3',
            'shift 3',
            'set -- serve --provider meta --preset empty "$@"',
        ])
    elif harness == "qwen":
        key = root / "synthetic-provider-key"
        key.write_text("fixture-only\n")
        key.chmod(0o600)
        lines.append("export OPENAI_BASE_URL=" + shlex.quote(endpoint))
        profile.update(model="fixture", providerKeyFile=str(key))
    else:
        env = {"HOME": str(state), "MINIMAX_DATA_DIR": str(state / ".minimax"),
               "PATH": f"{node.parent}:/usr/bin:/bin", "LANG": "C.UTF-8",
               "MINIMAX_TEST_PROVIDER_KEY": "fixture-only"}
        (state / ".minimax").mkdir(mode=0o700)
        selected_provider = subprocess.run([native, "provider", "add", "--use", "--name", "fixture",
                        "--base-url", endpoint, "--api-format", "openai-completions",
                        "--model", "fixture", "--api-key-env", "MINIMAX_TEST_PROVIDER_KEY"],
                       capture_output=True, text=True, cwd=root, env=env, timeout=20)
        assert selected_provider.returncode == 0, selected_provider.stderr[-2000:]
        # The fixture exercises the production adapter and installed CLI using
        # a synthetic account receipt. Native inference still uses the local
        # provider selected above, never a real subscription.
        selected = json.dumps({"minimaxModelSource": "token_plan",
                               "providers": [{"active": True, "kind": "minimax-oauth"}]})
        lines.extend([
            'if [ "$1 $2 $3" = "provider list --json" ]; then',
            "  printf '%s\\n' " + shlex.quote(selected),
            "  exit 0", "fi",
            "export MINIMAX_TEST_PROVIDER_KEY=fixture-only",
        ])
    lines.extend([
        "printf '%s\\n' \"$$\" > " + shlex.quote(str(root / "native-pid")),
        "exec " + shlex.quote(native) + ' "$@" 2> ' + shlex.quote(str(root / "native-stderr")),
    ])
    wrapper.write_text("\n".join(lines) + "\n")
    wrapper.chmod(0o700)
    profile_path = root / "profile.json"
    profile_path.write_text(json.dumps(profile))
    profile_path.chmod(0o600)
    worker = ROOT / {
        "muse": "adapters/muse/gateway-worker.mjs",
        "antigravity": "adapters/acp/gateway-worker.mjs",
    }.get(harness, f"adapters/acp/{harness}-gateway-worker.mjs")
    transport = ["/usr/bin/python3", str(status), str(status_doc)]
    section = f"interaction.{harness}_foreground"
    config = journey.config.read_text()
    assert config.count("topic_id=7\n") == 1
    journey.config.write_text(config.replace("topic_id=7\n", f'topic_id=7\nharness="{harness}"\n') + f"""
[{section}]
interaction_direct=true
agy_cli={json.dumps(harness == "antigravity")}
worker_command={json.dumps([str(node), str(worker), "--profile", str(profile_path)])}
[{section}.transport]
command={json.dumps(transport)}
source={{kind="body",being_ref="{BEING}",embodiment_id="{BODY}"}}
timeout_seconds=5
[{section}.resident_worker]
systemd_run="/usr/bin/systemd-run"
broker_command={json.dumps(["/usr/bin/python3", "-B", str(ROOT / "scripts/resident_worker.py")])}
state_root={json.dumps(str(directory))}
""")


def qualify(binary, harness, native, rollback=None):
    journey = Warm(binary)
    handler = {"muse": MuseCompletion, "antigravity": GeminiCompletion}.get(harness, LocalCompletion)
    provider = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    provider.release = Event()
    provider.entered = Event()
    provider.originals = 0
    provider.title_requests = 0
    provider.reminder_requests = 0
    provider.failure = None
    server = Thread(target=provider.serve_forever, daemon=True)
    server.start()
    try:
        journey.extra_env = {key: os.environ[key] for key in ("XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS")}
        journey.prepare()
        journey.stop()
        endpoint = f"http://127.0.0.1:{provider.server_port}"
        configure(journey, harness, native, endpoint if harness in {"muse", "antigravity"} else endpoint + "/v1")
        journey.start()
        journey.wait_control_socket(journey.socket)
        original = journey.admit(ORIGINAL, topic=7)
        if not provider.entered.wait(22):
            stderr = journey.root / "native-stderr"
            retained = journey.row("SELECT status,native_thread_id IS NOT NULL,resident_attempt IS NOT NULL FROM turns "
                                   "WHERE execution_harness=?", (harness,))
            raise AssertionError(f"Provider did not receive the {harness} turn: {provider.failure}; "
                                 f"retained={retained}; stderr={stderr.read_text()[-2400:] if stderr.exists() else ''}")
        active = ("SELECT id,native_thread_id,resident_attempt,status FROM turns "
                  "WHERE execution_harness=?")
        [(local, native_session, attempt, status)] = journey.row(active, (harness,))
        assert native_session and attempt and status == "running"
        if harness == "muse":
            command = journey.row("SELECT json_extract(doc,'$.native_muse_command_id') FROM "
                                  "interaction_instructions WHERE json_extract(doc,'$.local_turn')=?", (local,))
            assert len(command) == 1 and UUID(command[0][0])
        pid = int((journey.root / "native-pid").read_text())
        cgroup = pathlib.Path(f"/proc/{pid}/cgroup").read_text()
        assert "daimon-worker-" in cgroup
        assert cgroup != pathlib.Path(f"/proc/{journey.process.pid}/cgroup").read_text()
        replacements = [rollback, binary] if rollback is not None else [binary]
        for replacement in replacements:
            predecessor = journey.process.pid
            journey.stop()
            assert pathlib.Path(f"/proc/{pid}/cgroup").read_text() == cgroup
            journey.binary = replacement
            journey.start()
            journey.wait_control_socket(journey.socket)
            assert journey.process.pid != predecessor
            assert journey.row(active, (harness,)) == [(local, native_session, attempt, "running")]
            assert pathlib.Path(f"/proc/{pid}/cgroup").read_text() == cgroup
        provider.release.set()
        journey.wait(lambda: provider.failure or journey.has(ANSWER, 7), seconds=20)
        assert provider.failure is None, provider.failure
        assert provider.originals == 1, provider.originals
        assert provider.title_requests <= (1 if harness in {"minimax", "antigravity"} else 0), provider.title_requests
        assert journey.row(active, (harness,)) == [(local, native_session, attempt, "completed")]
        assert journey.row("SELECT count(*) FROM interaction_results WHERE local_turn=?", (local,)) == [(1,)]
        if harness == "muse":
            assert journey.row("SELECT json_extract(doc,'$.native_muse_command_id') FROM "
                               "interaction_instructions WHERE json_extract(doc,'$.local_turn')=?", (local,)) == command
        assert len([message for message, _ in journey.messages if ANSWER in message["text"]]) == 1
        assert journey.row("SELECT status FROM incoming_updates WHERE update_id=?", (original,)) == [("handled",)]
        journal = journey.root / "resident" / UUID(attempt).hex / "journal.sqlite"
        journey.wait(lambda: not journal.with_name("worker.sock").exists())
        with sqlite3.connect(journal.as_uri() + "?mode=ro", uri=True) as db:
            assert db.execute("SELECT json_extract(frame,'$.type') FROM input WHERE status='written' "
                              "ORDER BY seq").fetchall() == [("start",), ("submission_decision",)]
        print(f"PASS installed {harness} CLI stayed in the same native session through Gateway restart "
              f"(root requests: {provider.originals}, title: {provider.title_requests}, "
              f"goal reminder: {provider.reminder_requests})")
    finally:
        provider.release.set()
        journey.close()
        provider.shutdown()
        provider.server_close()
        server.join(timeout=5)


if __name__ == "__main__":
    binary, harness, native = sys.argv[1:]
    assert harness in {"qwen", "minimax", "muse", "antigravity"}
    rollback = os.environ.get("FOREGROUND_TEST_RESIDENT_ROLLBACK")
    qualify(str(pathlib.Path(binary).resolve()), harness, str(pathlib.Path(native).absolute()),
            str(pathlib.Path(rollback).resolve()) if rollback else None)
