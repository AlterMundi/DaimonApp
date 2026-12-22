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
# The harnesses whose topics are served through a foreground worker, as the
# journeys that name none go through them.
ROUTES = ("claude", "antigravity")
WORKER = r'''
import json, pathlib, sys, time, uuid
log = pathlib.Path(sys.argv[1])
if "--observe-models" in sys.argv:
    print(json.dumps([{"value": "opus", "resolved": "claude-opus-5-5"}]))
    sys.exit(0)
if "--observe-runtime" in sys.argv:
    print("{}")
    sys.exit(0)
packet = json.loads(sys.stdin.readline())
ids = {key: packet[key] for key in ("schema", "inputId", "sessionId")}
text = packet["text"]
if "resumeNativeSessionId" in packet:  # agy's shape
    resumed = packet["resumeNativeSessionId"]
    native, own = resumed or str(uuid.uuid4()), {}
else:
    resumed = packet.get("resume")
    native = resumed["sessionId"] if resumed else packet.get("freshNativeSessionId", packet["sessionId"])
    own = {"sessionScope": "a" * 64}
def send(kind, **fields):
    print(json.dumps(dict(ids, type=kind, **fields)), flush=True)
if "workspace" in packet:
    own["workspace"] = packet["workspace"]
send("prepare_submission", nativeSessionId=native, inputAcceptance=True, **own)
decision = json.loads(sys.stdin.readline())
assert decision["committed"], decision
if decision.get("observeAcceptance"):
    send("input_accepted", nativeSessionId=native)
with log.open("a") as out:
    seed = (packet.get("continuitySeed") or {}).get("text")
    out.write(json.dumps({"input": packet["inputId"], "text": text, "seed": seed,
                          "native": native, "resumed": bool(resumed)}) + "\n")
if "fixture-worker-dies" in text:
    sys.exit(3)
if "fixture-worker-quota" in text:  # its provider's quota refuses the turn
    limited = {"phase": "subscription_limited", "sessionId": native, "terminalObserved": True,
               "limit": {"window": "five_hour", "resets_at": int(time.time()) + 3600}}
    if "resumeNativeSessionId" not in packet:  # agy does not say whether it worked
        limited["workObserved"] = False
    send("outcome", outcome=limited)
    sys.exit(0)
if "fixture-worker-waits" in text:  # until the journey says so
    until = time.time() + 90
    while not pathlib.Path(str(log) + ".go").exists() and time.time() < until:
        time.sleep(0.1)
answer = "Alpha read the return."
if "fixture-worker-answers:" in text:
    word = text.split("fixture-worker-answers:")[1].split()[0]
    line = next(line for line in text.splitlines() if line.startswith("Addressed requests: "))
    requests = json.loads(line.split(": ", 1)[1])
    claim = {"requests": requests, "covered": [packet["inputId"]], "completed": requests}
    answer = f"The answer is {word}.\n<daimon-result>{json.dumps(claim)}</daimon-result>"
send("outcome", outcome={"phase": "completed", "sessionId": native, "text": answer})
'''


def make_portable(journey, name, topic, root, harness="claude"):
    """Rewrites the stopped old engine's profile and store so the topic is a
    portable session of the harness; returns the worker's log."""
    log = root / f"portable-{topic}.jsonl"
    worker = root / "portable-worker.py"
    worker.write_text(WORKER)
    host = root / "portable-host.py"
    host.write_text("import json,sys\nassert sys.argv[1:] == ['--body-status']\nprint(" + repr(json.dumps(
        {"schema": "dm.runtime.status/v1", "integrity": "ok", "being_ref": BEING, "manifest_hash": "a" * 64,
         "local_origin": {"embodiment_id": BODY, "incarnation_id": "fixture"}})) + ")\n")
    args = [sys.executable, str(worker), str(log)]
    config = journey.config.read_text().replace(
        f'name="{name}"\ntopic_id={topic}\n', f'name="{name}"\ntopic_id={topic}\nharness="{harness}"\n', 1)
    own = "agy_cli=true\n" if harness == "antigravity" else ""
    config += f"""
[interaction.{harness}_foreground]
{own}worker_command={json.dumps(args)}
interaction_direct=true
[interaction.{harness}_foreground.transport]
command={json.dumps([sys.executable, str(host)])}
source={{kind="body",being_ref="{BEING}",embodiment_id="{BODY}"}}
timeout_seconds=5
"""
    journey.config.write_text(config)
    with sqlite3.connect(str(journey.root / "state.sqlite")) as db:
        db.execute("UPDATE sessions SET selection_harness=?, codex_thread_id=NULL WHERE thread_id=?", (harness, topic))
    return log
