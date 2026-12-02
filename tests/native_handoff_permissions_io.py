#!/usr/bin/env python3
"""Qualify the Codex same-thread acknowledgement boundary with a local provider."""
import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
from queue import Queue
import subprocess
import sys
from tempfile import TemporaryDirectory
import threading
import time
import uuid


SCHEMA = {
    "type": "object",
    "properties": {"message": {"type": "string"}, "question": {"type": ["string", "null"]}},
    "required": ["message", "question"],
    "additionalProperties": False,
}
READER = "handoff_read_file"
SEED = "Seed retained history for this fixture."
ACK = "Acknowledge the selected checkout fixture."
WORK = "Continue work using the fixture's normal tool profile."
MESSAGE = "I inspected the fixture. Which checkout should I use?"
QUESTION = "Which checkout should I use?"


def message(text):
    return {"type": "message", "id": str(uuid.uuid4()), "role": "assistant",
            "phase": "final_answer", "content": [{"type": "output_text", "text": text}]}


def tool(name, ident, args):
    return {"type": "function_call", "name": name, "call_id": ident, "arguments": json.dumps(args)}


def qualify(binary, root, *, trusted_stop_hook=False):
    seed_file = root / "fixture.md"
    seed_file.write_text("Exact read-only fixture content.")
    forbidden = root / "forbidden-write"
    allowed = root / "work-write"
    seen = []
    errors = []

    class Provider(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            try:
                assert self.path == "/v1/responses"
                length = int(self.headers["Content-Length"])
                assert 0 < length <= 2 * 1024 * 1024 and len(seen) < 8
                request = json.loads(self.rfile.read(length))
                history = json.dumps(request["input"])
                tools = {item["name"] for item in request["tools"] if "name" in item}
                outputs = {item["call_id"]: item["output"] for item in request["input"]
                           if item.get("type") == "function_call_output" and item.get("call_id")}
                if WORK in history:
                    assert SEED in history and ACK in history and MESSAGE in history
                    assert request.get("text", {}).get("format") is None
                    assert "exec_command" in tools, tools
                    if "work-write" not in outputs:
                        stage, result = "work-tool", tool("exec_command", "work-write",
                                                          {"cmd": "touch work-write"})
                    else:
                        assert allowed.is_file()
                        stage, result = "work", message("Ordinary work continued.")
                elif ACK in history:
                    assert SEED in history
                    assert tools == {READER}, tools
                    assert request["text"]["format"]["schema"] == SCHEMA, request["text"]
                    if "fixture-read" not in outputs:
                        stage, result = "read", tool(READER, "fixture-read", {"path": "fixture.md"})
                    elif "fixture-write" not in outputs:
                        assert "Exact read-only fixture content." in json.dumps(outputs["fixture-read"])
                        stage, result = "denied-tool", tool(
                            "exec_command", "fixture-write", {"cmd": "touch forbidden-write"},
                        )
                    else:
                        assert "outside this turn's host ceiling" in outputs["fixture-write"], outputs["fixture-write"]
                        assert not forbidden.exists()
                        stage = "acknowledgement"
                        result = message(json.dumps({"message": MESSAGE, "question": QUESTION}))
                else:
                    assert SEED in history and "exec_command" in tools, tools
                    stage, result = "seed", message("Fixture history is retained.")
                seen.append(stage)
                events = [
                    {"type": "response.created", "response": {"id": str(uuid.uuid4())}},
                    {"type": "response.output_item.done", "item": result},
                    {"type": "response.completed", "response": {"id": str(uuid.uuid4()), "usage": {
                        "input_tokens": 10, "output_tokens": 2, "total_tokens": 12,
                    }}},
                ]
                payload = "".join(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n"
                                  for event in events).encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
            except Exception as error:
                errors.append(repr(error))
                self.send_error(500, "Native handoff fixture failed")

    with ThreadingHTTPServer(("127.0.0.1", 0), Provider) as provider:
        serving = threading.Thread(target=provider.serve_forever, daemon=True)
        serving.start()
        try:
            drive(binary, root, seed_file, provider.server_port, errors, trusted_stop_hook)
        finally:
            provider.shutdown()
            serving.join(timeout=5)
    assert not errors, errors
    assert seen == ["seed", "read", "denied-tool", "acknowledgement", "work-tool", "work"], seen
    assert not forbidden.exists() and allowed.is_file()


def drive(binary, root, seed_file, port, errors, trusted_stop_hook):
    native_home = root / "native-home"
    native_home.mkdir()
    config = f'''model="mock-model"
model_provider="mock_provider"
approval_policy="never"
sandbox_mode="danger-full-access"
[features]
plugins=false
enable_request_compression=false
[model_providers.mock_provider]
name="Handoff permissions fixture"
base_url="http://127.0.0.1:{port}/v1"
wire_api="responses"
request_max_retries=0
stream_max_retries=0
requires_openai_auth=false
supports_websockets=false
'''
    if trusted_stop_hook:
        notify = root / "notify.sh"
        notify.write_text('touch "$(dirname "$0")/legacy-hook-marker"\n')
        config = 'notify = ' + json.dumps(["/bin/sh", str(notify)]) + "\n" + config
        config += '''
[[hooks.Stop]]
[[hooks.Stop.hooks]]
type="command"
command="/usr/bin/touch stop-hook-marker"
'''
    (native_home / "config.toml").write_text(config)
    with (root / "native.log").open("w+") as log:
        process = subprocess.Popen([binary, "app-server", "--listen", "stdio://"], cwd=root,
                                   env={"PATH": "/usr/bin:/bin", "HOME": str(root),
                                        "CODEX_HOME": str(native_home), "RUST_LOG": "warn"},
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log, text=True)
        try:
            run_native(process, root, seed_file, errors, trusted_stop_hook)
        except Exception:
            log.seek(0)
            print(log.read()[-5000:], file=sys.stderr)
            raise
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
            process.stdin.close()
            process.stdout.close()


def run_native(process, root, seed_file, errors, trusted_stop_hook):
    messages = Queue(maxsize=256)
    def read_native():
        for line in process.stdout:
            messages.put(json.loads(line), timeout=5)

    threading.Thread(target=read_native, daemon=True).start()
    sequence = 0

    def send(value):
        process.stdin.write(json.dumps(value) + "\n")
        process.stdin.flush()

    def receive(deadline):
        remaining = deadline - time.monotonic()
        assert remaining > 0, errors
        return messages.get(timeout=remaining)

    def rpc(method, params, *, rejected=False):
        nonlocal sequence
        sequence += 1
        send({"id": sequence, "method": method, "params": params})
        deadline = time.monotonic() + 15
        while True:
            event = receive(deadline)
            if event.get("id") == sequence and "method" not in event:
                assert ("error" in event) == rejected, event
                return event["error"] if rejected else event["result"]

    def restricted(native, text):
        packet = {
            "turn": {"threadId": native, "input": [], "outputSchema": SCHEMA,
                     "toolOutput": {"name": "handoff_acknowledgement", "output": text, "retain": True}},
            "allowance": {"maxProviderAttempts": 8, "maxRequestBytes": 1024 * 1024,
                          "deadlineUnixMs": int(time.time() * 1000) + 30000},
            "hostRestrictions": {"permissions": ":read-only",
                                 "tools": [{"name": READER, "namespace": None}], "environment": {},
                                 "codeModeLimits": {"maxHeapSizeBytes": 32 * 1024 * 1024,
                                                    "maxYieldTimeMs": 1000}},
        }
        if trusted_stop_hook:
            packet["hostRestrictions"]["suppressHooks"] = True
        return packet

    def finish(native, selected, *, allow_read=False):
        deadline = time.monotonic() + 25
        observed_read = False
        while True:
            event = receive(deadline)
            if event.get("method") == "item/tool/call":
                assert allow_read and not observed_read, event
                params = event["params"]
                assert params["threadId"] == native and params["turnId"] == selected
                assert params["tool"] == READER and params["arguments"] == {"path": "fixture.md"}, params
                error = rpc("turn/startBoundedIfIdle", restricted(native, "Distinct idle-only probe."),
                            rejected=True)
                assert "idle-only turn was not submitted" in error["message"], error
                send({"id": event["id"], "result": {"success": True, "contentItems": [
                    {"type": "inputText", "text": seed_file.read_text()},
                ]}})
                observed_read = True
            if event.get("method") == "turn/completed":
                params = event["params"]
                assert params["threadId"] == native and params["turn"]["id"] == selected
                assert params["turn"]["status"] == "completed" and not errors, (params, errors)
                assert observed_read == allow_read
                return

    rpc("initialize", {"clientInfo": {"name": "native-handoff-fixture", "version": "1"},
                       "capabilities": {"experimentalApi": True}})
    send({"method": "initialized"})
    config = {}
    if trusted_stop_hook:
        hooks = rpc("hooks/list", {"cwds": [str(root)]})["data"][0]["hooks"]
        assert len(hooks) == 1, hooks
        config["hooks.state"] = {hook["key"]: {"trusted_hash": hook["currentHash"]} for hook in hooks}
    native = rpc("thread/start", {
        "config": config,
        "cwd": str(root), "sandbox": "danger-full-access", "approvalPolicy": "never",
        "dynamicTools": [{"name": READER, "description": "Read a fixture workspace file.",
                          "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}},
                                          "required": ["path"], "additionalProperties": False}}],
    })["thread"]["id"]
    if trusted_stop_hook:
        substituted = restricted(native, "Environment substitution fixture.")
        substituted["turn"]["environments"] = []
        error = rpc("turn/startBoundedIfIdle", substituted, rejected=True)
        assert "hook suppression requires the thread's existing environments" in error["message"], error
    for text in [SEED, ACK, WORK]:
        if text == ACK:
            turn = rpc("turn/startBoundedIfIdle", restricted(native, text))["turn"]
        else:
            turn = rpc("turn/start", {"threadId": native, "input": [{"type": "text", "text": text}]})["turn"]
        finish(native, turn["id"], allow_read=text == ACK)
        if trusted_stop_hook:
            for name in ("stop-hook-marker", "legacy-hook-marker"):
                marker = root / name
                if text == ACK:
                    assert not marker.is_file(), f"{name} was written during the restricted acknowledgement"
                else:
                    assert marker.is_file(), f"{name} was missing after ordinary work"
                    marker.unlink()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("codex_binary", type=Path)
    parser.add_argument("--trusted-stop-hook", action="store_true",
                        help="Require per-turn suppression of trusted Stop and legacy notification hooks.")
    args = parser.parse_args()
    with TemporaryDirectory(prefix="codex-handoff-permissions-") as directory:
        qualify(str(args.codex_binary.resolve(strict=True)), Path(directory),
                trusted_stop_hook=args.trusted_stop_hook)
    print("PASS Codex restricted acknowledgement reads and refuses shell; ordinary work resumes the same thread.")
