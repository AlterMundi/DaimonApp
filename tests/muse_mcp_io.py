#!/usr/bin/env python3
"""Qualify native Muse MCP receipts with disposable local model and tool peers."""

import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from shlex import quote
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from time import monotonic, sleep, time
from uuid import UUID, uuid4


MODEL = "muse-wonder-1.0-contributor"
OUTPUT = "Exact local tool result."
ARGUMENTS = {"word": "receipt"}


def command_id():
    value = bytearray(uuid4().bytes)
    value[:6] = int(time() * 1000).to_bytes(6, "big")
    value[6] = (value[6] & 15) | 112
    return str(UUID(bytes=bytes(value)))


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        model = {"id": MODEL, "object": "model", "metadata": {"muse-code": {
            "release_date": "2026-01-01", "is_hidden": False,
            "limit": {"context": 100_000, "output": 1024},
        }}}
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps({"object": "list", "data": [model]}).encode())

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if getattr(self.server, "expected_output", OUTPUT) in json.dumps(body):
            self.server.received_output = True
        tool_name = self.server.tool_name
        namespace = next((item["name"] for item in body.get("tools", [])
                          if item.get("type") == "namespace"
                          and any(tool["name"] == tool_name for tool in item["tools"])), None)
        arguments = None
        call_id = "fixture_call"
        if namespace and hasattr(self.server, "next_call"):
            arguments, call_id = self.server.next_call(body)
        elif namespace and not self.server.called:
            arguments = self.server.arguments
        if arguments is not None:
            self.server.called = True
            tool = {"type": "function_call", "id": f"fc_{call_id}", "call_id": call_id,
                    "name": f"{namespace}.{tool_name}", "status": "completed",
                    "arguments": json.dumps(arguments)}
            deltas = [
                {"type": "response.output_item.added", "item": {**tool, "status": "in_progress",
                    "arguments": ""}, "output_index": 0},
                {"type": "response.function_call_arguments.done", "item_id": tool["id"],
                    "call_id": tool["call_id"], "name": tool["name"],
                    "output_index": 0, "arguments": tool["arguments"]},
                {"type": "response.output_item.done", "item": tool, "output_index": 0},
            ]
        else:
            deltas = [{"type": "response.output_text.delta", "item_id": "msg_fixture",
                       "output_index": 0, "content_index": 0, "delta": "Fixture answer."}]
        response = {"id": "fixture-response", "object": "response", "model": MODEL,
                    "status": "in_progress", "output": []}
        events = [
            {"type": "response.created", "response": response},
            *deltas,
            {"type": "response.completed", "response": {**response, "status": "completed",
                "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}}},
        ]
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for sequence, event in enumerate(events, 1):
            self.wfile.write(("data: " + json.dumps({**event, "sequence_number": sequence}) + "\n\n").encode())


def tool_peer():
    for line in sys.stdin:
        request = json.loads(line)
        if "id" not in request:
            continue
        method = request["method"]
        if method == "initialize":
            result = {"protocolVersion": request["params"]["protocolVersion"],
                      "capabilities": {"tools": {}}, "serverInfo": {"name": "fixture", "version": "1"}}
        elif method == "tools/list":
            result = {"tools": [{"name": "read_marker", "description": "Read a fixture marker",
                "inputSchema": {"type": "object", "properties": {"word": {"type": "string"}}},
                "annotations": {"readOnlyHint": True}}]}
        else:
            assert method == "tools/call", method
            assert request["params"]["arguments"] == ARGUMENTS
            result = {"content": [{"type": "text", "text": OUTPUT}]}
        print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)


def fixture(server, home):
    server.called = False
    server.received_output = False
    config = home / ".config/muse"
    config.mkdir(parents=True)
    (config / "settings.json").write_text(json.dumps({"schema_version": 1, "endpoint_transport": {
        "base_url": f"http://127.0.0.1:{server.server_port}", "auth": "bearer",
    }}))
    (config / "auth.json").write_text(json.dumps({
        "schema_version": 1, "providers": {"meta": {"api_key": "dummy-loopback-credential"}},
    }))
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return thread


def qualify(binary):
    with TemporaryDirectory(prefix="muse-mcp-fixture-") as home, ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
        server.tool_name = "read_marker"
        server.arguments = ARGUMENTS
        thread = fixture(server, Path(home))
        child = subprocess.Popen([binary, "serve", "--provider", "meta", "--model", MODEL,
            "--trust-workspace", "--disable-shell", "--disable-write"], cwd=home,
            env={"HOME": home, "PATH": "/usr/bin:/bin"}, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)

        def send(message):
            child.stdin.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
            child.stdin.flush()

        def receive():
            line = child.stdout.readline()
            assert line, "Muse closed before its receipt"
            return json.loads(line)

        count = 0

        def call(method, params):
            nonlocal count
            count += 1
            send({"id": count, "method": method, "params": params})
            while True:
                reply = receive()
                if reply.get("id") == count:
                    assert "result" in reply, (method, reply.get("error"))
                    return reply["result"]

        try:
            host = call("initialize", {"clientInfo": {"name": "gateway_fixture", "version": "1"},
                "capabilities": {"requestedCapabilities": ["sessionMcp"], "experimentalApi": True}})
            assert "sessionMcp" in host["grantedCapabilities"]
            send({"method": "initialized"})
            opened = call("session/start", {"workspaceRoot": home, "commandId": command_id(),
                "approvalMode": "onRequest", "recoveryMode": "off",
                "config": {"mcpServers": {"fixture": {"transport": "stdio", "command": sys.executable,
                    "args": ["-Bu", str(Path(__file__).resolve()), "--tool-peer"]}}}})
            session = opened["session"]["sessionId"]
            deadline = monotonic() + 5
            while True:
                inventory = call("mcpServer/readInventory", {"sessionId": session})["servers"]
                if any(row["name"] == "fixture" and row["state"] == "connected" for row in inventory):
                    break
                assert monotonic() < deadline, inventory
                sleep(0.03)
            turn = call("turn/start", {"commandId": command_id(), "sessionId": session,
                "input": [{"type": "text", "text": "Read the fixture marker."}]})["turnId"]
            evidence = []
            approved = False
            approval_acknowledged = False
            while True:
                event = receive()
                params = event.get("params", {})
                item = params.get("item", {})
                if event.get("method") == "approval/requested":
                    assert not approved
                    assert params["sessionId"] == session and params["turnId"] == turn
                    assert params["toolName"] == "mcp__fixture__read_marker"
                    assert params["toolCallId"] == "fixture_call" and json.loads(params["rawArgs"]) == ARGUMENTS
                    assert any(choice["choiceId"] == "allow_once" for choice in params["availableChoices"])
                    send({"id": 100, "method": "approval/decide", "params": {
                        "approvalId": params["approvalId"], "requirementId": params["currentRequirementId"],
                        "sessionId": session, "commandId": command_id(), "choiceId": "allow_once",
                    }})
                    approved = True
                if event.get("id") == 100:
                    assert "result" in event, event.get("error")
                    approval_acknowledged = True
                if params.get("sessionId") == session and item.get("turnId") == turn:
                    if item.get("kind") not in ("userMessage", "agentMessage", "reminderChild"):
                        evidence.append((event["method"], item))
                if event.get("method") == "turn/completed" and params.get("turnId") == turn:
                    assert params["terminal"] == "completed", params
                    break
            assert approved and approval_acknowledged and server.called and server.received_output, evidence
            assert [method for method, _ in evidence] == ["item/started", "item/completed"], evidence
            started, finished = (item for _, item in evidence)
            assert started["itemId"] == finished["itemId"]
            for item in (started, finished):
                assert item["kind"] == "toolCall" and item["tool"] == "mcp__fixture__read_marker"
                assert item["callId"] == "fixture_call" and json.loads(item["args"]) == ARGUMENTS
            assert started["status"] == "inProgress"
            assert finished["status"] == "completed" and finished["visibleOutput"] == OUTPUT
            print("PASS Muse native approval, exact MCP call receipt, and tool result visible to the model")
        finally:
            child.terminate()
            child.wait(timeout=5)
            server.shutdown()
            thread.join(timeout=5)


def worker_fixture(binary, home):
    wrapper = home / "muse"
    wrapper.write_text("#!/bin/sh\n"
        "if [ \"$*\" = 'usage --json' ]; then\n"
        "  printf '%s\\n' '{\"schemaVersion\":1,\"allowance\":{\"tier\":\"loopback\"}}'\n"
        "  exit 0\nfi\n"
        f'exec {quote(binary)} "$@"\n')
    wrapper.chmod(0o700)
    body = {"beingRef": "dm:being:v1:" + "a" * 43, "manifestHash": "a" * 64,
            "incarnationId": "fixture-incarnation", "embodimentId": "fixture-muse"}
    status = {"schema": "dm.runtime.status/v1", "integrity": "ok", "being_ref": body["beingRef"],
              "manifest_hash": body["manifestHash"], "local_origin": {
                  "embodiment_id": body["embodimentId"], "incarnation_id": body["incarnationId"],
              }}
    command = [sys.executable, "-c", f'import json,sys; json.load(sys.stdin); print({json.dumps(json.dumps(status))})']
    profile = home / "profile.json"
    profile.touch(mode=0o600)
    profile.write_text(json.dumps({"binary": str(wrapper), "home": str(home), "model": MODEL,
        "provider": "meta", "trustWorkspace": True, "matrixTools": {
            "body": body, "matrixStatusCommand": command,
        }}))
    worker = Path(__file__).resolve().parents[1] / "adapters/muse/gateway-worker.mjs"
    return body, command, ["node", str(worker), "--profile", str(profile)]


def qualify_worker(binary):
    with TemporaryDirectory(prefix="muse-controller-fixture-") as temporary, ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
        home = Path(temporary)
        server.tool_name = "interaction_controller"
        server.arguments = {"operation": "capabilities", "arguments": {}}
        thread = fixture(server, home)
        body, _, worker = worker_fixture(binary, home)
        child = subprocess.Popen(worker,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        identity = {"schema": "daimon-gateway.muse-turn/v1",
                    "inputId": str(uuid4()), "sessionId": str(uuid4())}

        def send(kind, **data):
            child.stdin.write(json.dumps({**identity, "type": kind, **data}) + "\n")
            child.stdin.flush()

        def expect(kind):
            raw = child.stdout.readline()
            assert raw, f"Worker closed before {kind}"
            frame = json.loads(raw)
            assert frame["type"] == kind and all(frame[key] == value for key, value in identity.items()), frame
            return frame

        try:
            send("start", body=body, text="Call the coordination fixture.", workspace=str(home),
                 resumeNativeSessionId=None, controller=True)
            prepared = expect("prepare_submission")
            session = prepared["nativeSessionId"]
            send("submission_decision", committed=True, observeAcceptance=True)
            assert expect("input_accepted")["nativeSessionId"] == session
            call = expect("controller_call")
            assert call["nativeSessionId"] == session and call["callId"] == 1
            assert call["operation"] == "capabilities" and call["arguments"] == {}
            send("controller_reply", callId=1, success=True, text=OUTPUT)
            outcome = expect("outcome")["outcome"]
            assert outcome["phase"] == "completed" and outcome["sessionId"] == session, outcome
            assert outcome["commandId"] == prepared["commandId"] and server.received_output
            assert child.wait(timeout=5) == 0
            print("PASS Muse worker relays the exact native tool receipt and controller result")
        finally:
            if child.poll() is None:
                child.terminate()
                child.wait(timeout=5)
            server.shutdown()
            thread.join(timeout=5)


def qualify_gateway(gateway, muse):
    from session_requests_io import Sessions

    journey = Sessions(gateway, control=True)
    with ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
        try:
            journey.prepare(seed_entry=True)
            journey.stop()
            home = journey.root / "muse-home"
            home.mkdir()
            server.tool_name = "interaction_controller"
            server.expected_output = "Exact canonical return from Beta."
            original = "Coordinate one fixture task and retain the result."
            calls = []

            def next_call(body):
                entries = body.get("input", [])
                if original not in json.dumps(entries) or len(calls) >= 2:
                    return None, ""
                if not calls:
                    calls.append("coordination_inputs")
                    return {"operation": calls[0], "arguments": {}}, "fixture_inputs"
                output = next((item["output"] for item in entries if item.get("type") == "function_call_output"
                    and item.get("call_id") == "fixture_inputs"), None)
                if not output:
                    return None, ""
                inputs = json.loads(output)["inputs"]
                calls.append("session_request")
                return {"operation": calls[1], "arguments": {
                    "parent_instruction": inputs[0]["instruction"], "request_id": "muse-fixture-return",
                    "selector": "Beta", "text": "Relay back the selected canonical fixture result.",
                }}, "fixture_request"

            server.next_call = next_call
            thread = fixture(server, home)
            body, command, worker = worker_fixture(muse, home)
            worker[0] = "/usr/bin/node"
            config = journey.config.read_text().replace('topic_id=7\n', 'topic_id=7\nharness="muse"\n')
            journey.config.write_text(config + f"""
[interaction.muse_foreground]
interaction_direct=true
worker_command={json.dumps(worker)}
[interaction.muse_foreground.transport]
command={json.dumps(command)}
source={{kind="body",being_ref="{body["beingRef"]}",embodiment_id="{body["embodimentId"]}"}}
timeout_seconds=5
""")
            journey.start()
            journey.allow_native_launch = True
            journey.admit(original, topic=7)
            journey.wait(lambda: journey.has("Fixture answer.", 7), seconds=20)
            journey.wait(lambda: journey.instructions(8) and journey.instructions(8)[-1][1] == "accepted")
            assert calls == ["coordination_inputs", "session_request"]
            journey.answer(8, server.expected_output)
            journey.wait(lambda: journey.row("""
                SELECT count(*),count(DISTINCT t.native_thread_id) FROM interaction_instructions i JOIN turns t
                  ON t.id=json_extract(i.doc,'$.local_turn')
                WHERE t.execution_harness='muse' AND t.status='completed'
                  AND json_extract(i.doc,'$.native_input_accepted')=1
            """) == [(2, 1)], seconds=20)
            assert server.received_output
            assert len(journey.instructions(8)) == 1
            assert journey.row("SELECT phase FROM interaction_session_requests WHERE caller_topic=7") == [("returned",)]
            print("PASS attributed Muse handoff returns once to the requesting native session")
        finally:
            journey.close()
            if "thread" in locals():
                server.shutdown()
                thread.join(timeout=5)


if __name__ == "__main__":
    if sys.argv[1] == "--tool-peer":
        tool_peer()
    else:
        binary = str(Path(sys.argv[1]).resolve())
        qualify(binary)
        qualify_worker(binary)
        if len(sys.argv) > 2:
            qualify_gateway(str(Path(sys.argv[2]).resolve()), binary)
