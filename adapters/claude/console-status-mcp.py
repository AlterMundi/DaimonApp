#!/usr/bin/env python3
"""daimon_status for the persistent console: run the owner's observation command."""
import json
import subprocess
import sys

LIMIT = 128 * 1024


def status(command, body):
    source = {"source": {"being_ref": body["beingRef"], "embodiment_id": body["embodimentId"]}}
    out = subprocess.run(command, input=json.dumps(source).encode(), capture_output=True,
                         timeout=20, check=True, env={"PATH": "/usr/bin:/bin"})
    value = json.loads(out.stdout)
    ok = (value.get("schema") == "dm.runtime.status/v1" and value.get("integrity") == "ok"
          and value.get("being_ref") == body["beingRef"] and value.get("manifest_hash") == body["manifestHash"]
          and (value.get("local_origin") or {}).get("embodiment_id") == body["embodimentId"]
          and (value.get("local_origin") or {}).get("incarnation_id") == body["incarnationId"])
    if not ok:
        raise ValueError("Matrix body changed")
    return value


def main(config_path):
    config = json.load(open(config_path))
    tools = [{"name": "daimon_status", "description": "Read authenticated metadata for this Matrix body.",
              "inputSchema": {"type": "object", "properties": {}}}]
    for line in sys.stdin.buffer:
        if len(line) > LIMIT:
            continue
        request = json.loads(line)
        if "id" not in request:
            continue
        method, params = request.get("method"), request.get("params") or {}
        reply = {"jsonrpc": "2.0", "id": request["id"]}
        if method == "initialize":
            reply["result"] = {"protocolVersion": params.get("protocolVersion", "2024-11-05"),
                               "capabilities": {"tools": {}}, "serverInfo": {"name": "matrix", "version": "1.0.0"}}
        elif method == "tools/list":
            reply["result"] = {"tools": tools}
        elif method == "tools/call":
            try:
                text = json.dumps(status(config["command"], config["body"]))
                reply["result"] = {"content": [{"type": "text", "text": text}]}
            except Exception:
                reply["result"] = {"isError": True, "content": [{"type": "text", "text": "Matrix body unavailable."}]}
        elif method == "ping":
            reply["result"] = {}
        else:
            reply["error"] = {"code": -32601, "message": "Method unavailable"}
        print(json.dumps(reply), flush=True)


if __name__ == "__main__":
    main(sys.argv[1])
