#!/usr/bin/env python3
"""A portable topic session for the old engine's journeys (core M4, review
r10): the topic is served by a synthetic Claude worker bound to its route
(selection_harness=claude, no Codex thread). The worker logs every input it
receives and answers it. Zero model calls. Kept outside tests/core_journeys,
which names no harness."""
import json
import sqlite3
import sys

BEING = "dm:being:v1:" + "A" * 43
BODY = "embodiment:fixture"
WORKER = r'''
import json, pathlib, sys
log = pathlib.Path(sys.argv[1])
if "--observe-models" in sys.argv:
    print(json.dumps([{"value": "opus", "resolved": "claude-opus-5-5"}]))
    sys.exit(0)
if "--observe-runtime" in sys.argv:
    print("{}")
    sys.exit(0)
packet = json.loads(sys.stdin.readline())
ids = {key: packet[key] for key in ("schema", "inputId", "sessionId")}
resume = packet.get("resume")
native = resume["sessionId"] if resume else packet.get("freshNativeSessionId", packet["sessionId"])
def send(kind, **fields):
    print(json.dumps(dict(ids, type=kind, **fields)), flush=True)
scope = {"workspace": packet["workspace"]} if "workspace" in packet else {}
send("prepare_submission", nativeSessionId=native, sessionScope="a" * 64, inputAcceptance=True, **scope)
decision = json.loads(sys.stdin.readline())
assert decision["committed"], decision
if decision.get("observeAcceptance"):
    send("input_accepted", nativeSessionId=native)
with log.open("a") as out:
    seed = (packet.get("continuitySeed") or {}).get("text")
    out.write(json.dumps({"input": packet["inputId"], "text": packet["text"], "seed": seed,
                          "native": native, "resumed": bool(resume)}) + "\n")
send("outcome", outcome={"phase": "completed", "sessionId": native, "text": "Alpha read the return."})
'''


def make_portable(journey, name, topic, root):
    """Rewrites the stopped old engine's profile and store so the topic is a
    portable Claude session; returns the worker's log."""
    log = root / f"portable-{topic}.jsonl"
    worker = root / "portable-worker.py"
    worker.write_text(WORKER)
    host = root / "portable-host.py"
    host.write_text("import json,sys\nassert sys.argv[1:] == ['--body-status']\nprint(" + repr(json.dumps(
        {"schema": "dm.runtime.status/v1", "integrity": "ok", "being_ref": BEING, "manifest_hash": "a" * 64,
         "local_origin": {"embodiment_id": BODY, "incarnation_id": "fixture"}})) + ")\n")
    args = [sys.executable, str(worker), str(log)]
    config = journey.config.read_text().replace(
        f'name="{name}"\ntopic_id={topic}\n', f'name="{name}"\ntopic_id={topic}\nharness="claude"\n', 1)
    config += f"""
[interaction.claude_foreground]
worker_command={json.dumps(args)}
interaction_direct=true
[interaction.claude_foreground.transport]
command={json.dumps([sys.executable, str(host)])}
source={{kind="body",being_ref="{BEING}",embodiment_id="{BODY}"}}
timeout_seconds=5
"""
    journey.config.write_text(config)
    with sqlite3.connect(str(journey.root / "state.sqlite")) as db:
        db.execute("UPDATE sessions SET selection_harness='claude', codex_thread_id=NULL WHERE thread_id=?", (topic,))
    return log
