#!/usr/bin/env python3
"""Expose the owning Gateway turn's scoped controller to interactive Claude."""
import json
from pathlib import Path
import socket
import sys

LIMIT = 128 * 1024
NO_TURN = ("No Gateway turn holds this console's controller right now, so nothing was sent. "
           "The controller is available while a Gateway turn that grants it is open in this "
           "console; native work that continues after that turn has none.")


class NotSent(Exception):
    """The controller socket refused the call before any byte left."""


def read_message(stream):
    line = stream.readline(LIMIT + 1)
    if not line:
        return None
    if len(line) > LIMIT or not line.endswith(b"\n"):
        raise ValueError("Controller message exceeds bound")
    message = json.loads(line)
    if not isinstance(message, dict):
        raise ValueError("Expected a controller object")
    return message


def call(path, params):
    arguments = params.get("arguments", {})
    if params.get("name") != "interaction_controller" or not isinstance(arguments, dict):
        raise ValueError("Unknown controller tool")
    operation = arguments.get("operation")
    payload = arguments.get("arguments", {})
    if not isinstance(operation, str) or not 1 <= len(operation) <= 64 or not isinstance(payload, dict):
        raise ValueError("Expected a controller operation and arguments")
    data = json.dumps({"operation": operation, "arguments": payload}).encode()
    if len(data) > 16 * 1024:
        raise ValueError("Controller arguments exceed bound")
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(35)
        try:
            connection.connect(str(path))
        except (FileNotFoundError, ConnectionRefusedError) as error:
            raise NotSent from error
        connection.sendall(data + b"\n")
        with connection.makefile("rb") as source:
            result = read_message(source)
    if result is None:
        raise ValueError("Controller reply was not confirmed")
    return result


def serve(path):
    tools = [{"name": "interaction_controller",
              "description": ("Call the current Gateway turn controller. Discover operations with "
                              "capabilities. Available only while a Gateway turn that grants it is open."),
              "inputSchema": {"type": "object", "required": ["operation"],
                              "properties": {"operation": {"type": "string"},
                                             "arguments": {"type": "object"}}}}]
    while (request := read_message(sys.stdin.buffer)) is not None:
        if "id" not in request:
            continue
        method = request.get("method")
        params = request.get("params") or {}
        reply = {"jsonrpc": "2.0", "id": request["id"]}
        try:
            if method == "initialize":
                reply["result"] = {"protocolVersion": params.get("protocolVersion", "2024-11-05"),
                                   "capabilities": {"tools": {}},
                                   "serverInfo": {"name": "gateway", "version": "1.0.0"}}
            elif method == "tools/list":
                reply["result"] = {"tools": tools}
            elif method == "tools/call":
                reply["result"] = call(path, params)
            elif method == "ping":
                reply["result"] = {}
            else:
                reply["error"] = {"code": -32601, "message": "Method unavailable"}
        except NotSent:
            reply["result"] = {"isError": True, "content": [{"type": "text", "text": NO_TURN}]}
        except (OSError, ValueError):
            reply["result"] = {"isError": True, "content": [{"type": "text",
                "text": "Controller outcome unconfirmed. Inspect the retained effect before retrying."}]}
        print(json.dumps(reply), flush=True)


if __name__ == "__main__":
    serve(Path(sys.argv[1]))
