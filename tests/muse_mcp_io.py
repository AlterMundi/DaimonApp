#!/usr/bin/env python3
"""Qualify native Muse MCP receipts with disposable local model and tool peers."""

import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from time import monotonic, sleep, time
from uuid import UUID, uuid4


MODEL = "fixture-model"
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
        if OUTPUT in json.dumps(body):
            self.server.received_output = True
        namespace = next((item["name"] for item in body.get("tools", [])
                          if item.get("type") == "namespace"
                          and any(tool["name"] == "read_marker" for tool in item["tools"])), None)
        if namespace and not self.server.called:
            self.server.called = True
            tool = {"type": "function_call", "id": "fc_fixture", "call_id": "fixture_call",
                    "name": f"{namespace}.read_marker", "status": "completed",
                    "arguments": json.dumps(ARGUMENTS)}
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


def qualify(binary):
    with TemporaryDirectory(prefix="muse-mcp-fixture-") as home, ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
        server.called = False
        server.received_output = False
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        config = Path(home) / ".config/muse"
        config.mkdir(parents=True)
        (config / "settings.json").write_text(json.dumps({"schema_version": 1, "endpoint_transport": {
            "base_url": f"http://127.0.0.1:{server.server_port}", "auth": "bearer",
        }}))
        (config / "auth.json").write_text(json.dumps({
            "schema_version": 1, "providers": {"meta": {"api_key": "dummy-loopback-credential"}},
        }))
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


if __name__ == "__main__":
    if sys.argv[1] == "--tool-peer":
        tool_peer()
    else:
        qualify(str(Path(sys.argv[1]).resolve()))
