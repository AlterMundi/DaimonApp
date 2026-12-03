#!/usr/bin/env python3
"""Worker MCP tool for the scoped Home publisher of one Gateway topic.

Register it in the harness's MCP configuration for one topic:
    home-publisher-mcp.py --base URL --credential FILE
The credential is the owner-enrolled per-topic grant. The being's Home bearer
stays in the receiving Gateway, which resolves the topic, actor and Home. Tool
names and inputs match daimon-home's publisher, so a harness registers either
the same way.
"""
import argparse
import json
from pathlib import Path
import sys
from urllib.error import HTTPError, URLError
from urllib.parse import urlsplit
from urllib.request import Request, urlopen

LIMIT = 1024 * 1024
SURFACES = {"type": "array", "items": {"enum": ["web", "holodeck"]}, "uniqueItems": True}
TEXT = {"type": "string"}


def schema(properties, required):
    return {"type": "object", "properties": properties, "required": list(required), "additionalProperties": False}


ARGS = {"type": "object", "properties": {
    "title": TEXT, "kind": {"enum": ["note", "link"]}, "content": TEXT, "publication": TEXT,
    "readers": {"type": "array", "items": TEXT}, "hiddenOn": SURFACES}}
TOOLS = [
    {"name": "read", "description": "Read this being's current Home revision and publications.",
     "inputSchema": schema({}, ())},
    {"name": "publish", "description": "Publish or revise a note or HTTPS link in this being's Home using the "
                                      "observed revision and a stable key. readers [] is the pair; hiddenOn hides it "
                                      "on the web or Holodeck surface only. Reuse the exact inputs to retry.",
     "inputSchema": schema({"expectedRevision": TEXT, "idempotencyKey": TEXT, "args": ARGS},
                           ("expectedRevision", "idempotencyKey", "args"))},
    {"name": "set-visibility", "description": "Hide a publication on selected Home surfaces (web, holodeck); [] shows "
                                             "it wherever Home allows. A filter never grants access.",
     "inputSchema": schema({"expectedRevision": TEXT, "idempotencyKey": TEXT,
                            "args": schema({"publication": TEXT, "hiddenOn": SURFACES}, ("publication", "hiddenOn"))},
                           ("expectedRevision", "idempotencyKey", "args"))},
]
ROUTES = {"read": ("GET", ""), "publish": ("POST", "/publications"), "set-visibility": ("POST", "/visibility")}


class Refusal(Exception):
    pass


def selected_base(base):
    target = urlsplit(base)
    if not (target.scheme == "https" or target.scheme == "http" and target.hostname in ("127.0.0.1", "::1")) \
            or target.query or target.fragment or target.username:
        raise Refusal("invalid_gateway_base")
    return base.rstrip("/")


def credential(path):
    value = json.loads(Path(path).read_text())
    if (not isinstance(value, dict) or value.get("schema") != "daimon.home-topic-publisher/v1"
            or not isinstance(value.get("topic"), str) or not isinstance(value.get("authorization"), str)):
        raise Refusal("invalid_publisher_credential")
    return value


def call(base, credential_path, name, inputs, opener=urlopen):
    if name not in ROUTES or not isinstance(inputs, dict):
        raise Refusal("invalid_tool_input")
    selected = credential(credential_path)  # Read per call: rotation and revocation apply at once.
    method, suffix = ROUTES[name]
    if method == "GET" and inputs:
        raise Refusal("invalid_tool_input")
    request = Request(selected_base(base) + "/api/gateway/v1/topics/" + selected["topic"] + "/home" + suffix,
                      method=method, headers={"Authorization": selected["authorization"],
                                              "Accept": "application/json"},
                      data=json.dumps(inputs).encode() if method == "POST" else None)
    if method == "POST":
        request.add_header("Content-Type", "application/json")
    try:
        with opener(request, timeout=10) as response:
            return json.loads(response.read(LIMIT + 1)[:LIMIT])
    except HTTPError as error:
        try:
            reason = json.loads(error.read(4096)).get("reason")
        except (ValueError, AttributeError):
            reason = None
        raise Refusal(reason if isinstance(reason, str) else "gateway_refused") from None
    except (URLError, OSError, ValueError):
        raise Refusal("gateway_unavailable") from None


def dispatch(base, credential_path, packet, opener=urlopen):
    method, params = packet.get("method"), packet.get("params", {})
    if method == "initialize":
        requested = params.get("protocolVersion") if isinstance(params, dict) else None
        supported = ("2025-03-26", "2025-06-18", "2025-11-25")
        return {"protocolVersion": requested if requested in supported else supported[-1],
                "capabilities": {"tools": {}}, "serverInfo": {"name": "gateway-home-publisher", "version": "1"}}
    if method == "ping":
        return {}
    if method == "tools/list":
        return {"tools": TOOLS}
    if method != "tools/call":
        return None
    try:
        if not isinstance(params, dict):
            raise Refusal("invalid_tool_input")
        result = call(base, credential_path, params.get("name"), params.get("arguments", {}), opener)
        return {"content": [{"type": "text", "text": json.dumps(result, sort_keys=True)}]}
    except (Refusal, OSError, ValueError) as error:
        return {"isError": True, "content": [{"type": "text", "text": str(error) if isinstance(error, Refusal)
                                              else "publisher_unavailable"}]}


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", required=True)
    parser.add_argument("--credential", required=True, type=Path)
    args = parser.parse_args()
    while raw := sys.stdin.buffer.readline(LIMIT + 1):
        if len(raw) > LIMIT:
            raise SystemExit("Home publisher MCP message exceeds its bound")
        try:
            packet = json.loads(raw)
        except (ValueError, RecursionError):
            continue
        if not isinstance(packet, dict) or "id" not in packet:
            continue
        result = dispatch(args.base, args.credential, packet)
        output = {"jsonrpc": "2.0", "id": packet["id"]}
        if result is None:
            output["error"] = {"code": -32601, "message": "Method not found"}
        else:
            output["result"] = result
        print(json.dumps(output), flush=True)


if __name__ == "__main__":
    main()
