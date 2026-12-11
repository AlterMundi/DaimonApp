#!/usr/bin/env python3
"""J6 class F10 (core-spec §2.1 rule 5): a heartbeat return to a Claude-served
general that is proven unsent stays unsent and is delivered by a later attempt.

The general conversation is served by a synthetic Claude worker that makes its
own controller calls: for the human's web original it dispatches Beta (Codex).
The heartbeat's session-progress lane offers Beta's progress to the general as
an attributed internal return. The worker refuses the first attempt before any
native write, the way a console that fails to start does.

- The return keeps its retained_unsent receipt: the generic settlement that
  follows the worker does not relabel it uncertain.
- A return left labelled uncertain by that settlement, as #1510 found in
  production (seeded here), is settled back by the owner's pause and resume.
- The next attempt delivers it once, and a later batch is offered and
  delivered (attention is not stuck).

The Codex app server, the Claude worker and the Matrix host are synthetic; zero
model calls.
"""
import json
import sqlite3
from datetime import datetime, timedelta, timezone
from pathlib import Path
import sys
import time
import uuid

from workflow_io import WorkflowJourney

BEING = "dm:being:v1:" + "A" * 43
BODY = "embodiment:fixture"
WORKER = r"""
import json
import pathlib
import sys

log, original_path = map(pathlib.Path, sys.argv[1:3])
if "--observe-models" in sys.argv:
    print(json.dumps([{"value": "opus", "resolved": "claude-opus-5-5"}]))
    sys.exit(0)
if "--observe-runtime" in sys.argv:
    print("{}")
    sys.exit(0)
packet = json.loads(sys.stdin.readline())
ids = {key: packet[key] for key in ("schema", "inputId", "sessionId")}
text = packet["text"]
resume = packet.get("resume")
native = resume["sessionId"] if resume else packet.get("freshNativeSessionId", packet["sessionId"])
internal = text.startswith("[Gateway internal return")
entries = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
# Each delivery attempt is a new input; count this return's earlier attempts.
attempt = 1 + sum(1 for e in entries if e["internal"] == internal)
entry = {"input": packet["inputId"], "internal": internal, "attempt": attempt,
         "controller": packet.get("controller"), "text": text}


def send(kind, **fields):
    print(json.dumps(dict(ids, type=kind, **fields)), flush=True)


def receive():
    return json.loads(sys.stdin.readline())


calls = [0]


def call(operation, arguments):
    calls[0] += 1
    send("controller_call", nativeSessionId=native, callId=calls[0], operation=operation, arguments=arguments)
    reply = receive()
    assert reply["type"] == "controller_reply" and reply["success"], (operation, reply)
    return json.loads(reply["text"])


if internal and attempt == 1:
    # The console fails to start: refused before any native write.
    entry["step"] = "console_unit_start_failed"
    entry["return"] = json.loads(text.split("\n\n", 1)[1])["return_id"]
    with log.open("a") as output:
        output.write(json.dumps(entry) + "\n")
    send("outcome", outcome={"phase": "not_submitted", "reason": "console_unit_start_failed"})
    sys.exit(0)
send("prepare_submission", nativeSessionId=native, workspace=packet.get("workspace"),
     sessionScope="a" * 64, inputAcceptance=True)
decision = receive()
assert decision["committed"], decision
if decision.get("observeAcceptance"):
    send("input_accepted", nativeSessionId=native)
if internal:
    batch = json.loads(text.split("\n\n", 1)[1])
    entry["return"] = batch["return_id"]
    entry["offers"] = [o["key"] for o in batch["evidence"]["offers"]]
    # Record the review of this exact batch, as the batch asks.
    call(batch["after_review"]["operation"], batch["after_review"]["arguments"])
    reply = "Noted Beta's progress."
else:
    routed = call("dispatch", {"input_ref": original_path.read_text(), "destinations": [
        {"selector": "Beta", "relation": "new", "requests": []}]})
    entry["routed"] = routed["results"][0]["new_admission"]
    reply = "Beta is working on it."
entry["step"] = "completed"
with log.open("a") as output:
    output.write(json.dumps(entry) + "\n")
send("outcome", outcome={"phase": "completed", "sessionId": native, "text": reply})
"""


def run(binary):
    j = WorkflowJourney(binary)
    j.continuity_round_trip = True
    try:
        j.start()
        for topic in (7, 8, 1):
            j.admit("Seed synthetic owned native context", topic=topic)
            j.wait(lambda: j.has("Initial goal turn delivered.", topic))
            j.idle()
        j.stop()
        worker = j.root / "general-worker.py"
        worker.write_text(WORKER)
        log = j.root / "general-worker.jsonl"
        original_file = j.root / "general-original.txt"
        host = j.root / "general-host.py"
        host.write_text("import json,sys\nassert sys.argv[1:] == ['--body-status']\nprint(" +
                        repr(json.dumps({"schema": "dm.runtime.status/v1", "integrity": "ok",
                             "being_ref": BEING, "manifest_hash": "a" * 64,
                             "local_origin": {"embodiment_id": BODY, "incarnation_id": "fixture"}})) + ")\n")
        args = [sys.executable, str(worker), str(log), str(original_file)]
        config = j.config.read_text().replace(
            "[interaction]\n", '[interaction]\ngeneral_harness="claude"\n', 1)
        config += j.target_config + f"""
[interaction.claude_foreground]
worker_command={json.dumps(args)}
interaction_direct=true
[interaction.claude_foreground.transport]
command={json.dumps([sys.executable, str(host)])}
source={{kind="body",being_ref="{BEING}",embodiment_id="{BODY}"}}
timeout_seconds=5
"""
        j.config.write_text(config)
        j.start()
        j.wait_control_socket(j.socket)
        j.routing = True

        def entries(**match):
            seen = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
            return [e for e in seen if all(e.get(k) == v for k, v in match.items())]

        def producer():
            # Fixture read and seeding of the old engine's heartbeat producer
            # record; the outcome assertions read the worker and the surfaces.
            rows = j.row("SELECT key,value FROM bot_state WHERE key LIKE 'heartbeat_producer:%'")
            return rows[0] if rows else (None, None)

        def returns():
            _, value = producer()
            return json.loads(value)["native_returns"] if value else []

        def seed_label(phase):
            key, value = producer()
            parent = json.loads(value)
            parent["native_returns"][0]["phase"] = phase
            with sqlite3.connect(j.root / "state.sqlite") as db:
                db.execute("UPDATE bot_state SET value=? WHERE key=?", (json.dumps(parent), key))

        binding = j.read("presentation", "list", "0", "0")["result"]["binding"]
        original = str(uuid.uuid4())
        original_file.write_text(original)
        j.read("input", "submit-human", json.dumps({"id": original, "binding": binding,
               "text": "Ask Beta to verify the totals and keep me posted."}))
        try:
            j.wait(lambda: entries(internal=False, step="completed"), seconds=60)
            declared, = entries(internal=False, step="completed")
            assert declared["controller"] is True and declared["routed"] is True, declared
            j.wait(lambda: j.instructions(8) and j.instructions(8)[0][1] == "accepted", seconds=60)
            j.wait(lambda: not j.observe_running(1), seconds=60)
            # The heartbeat offers Beta's progress to the general (session progress lane).
            paused = j.read("heartbeat", "pause")["result"]
            expiry = int((datetime.now(timezone.utc) + timedelta(minutes=5)).timestamp() * 1000)
            j.read("heartbeat", "configure-resources", str(paused["generation"]), json.dumps({
                "contract_id": str(uuid.uuid4()), "max_provider_attempts": 12,
                "provider_attempts_per_execution": 3, "max_request_bytes": 1024 * 1024,
                "execution_seconds": 60, "expires_at_unix_ms": expiry}))
            j.read("heartbeat", "configure-producer", str(paused["generation"]), json.dumps({
                "interval_seconds": 30, "max_checks": 6, "expires_at_unix_ms": expiry,
                "matrix_replies": False, "workflows": False, "session_progress": True}))
            j.answer_worker(8, "Beta is still verifying the totals.", finish=False, phase="commentary")
            j.read("heartbeat", "resume-lane", "session_progress", str(paused["generation"]), "0")
            j.read("heartbeat", "resume", str(paused["generation"]))
            # Attempt 1 is refused before any native write, as a console that
            # fails to start. Its receipt stays retained_unsent: the generic
            # settlement after the worker must not relabel it uncertain (F10).
            j.wait(lambda: entries(internal=True, step="console_unit_start_failed"), seconds=90)
            j.wait(lambda: returns() and returns()[0]["phase"] in ("retained_unsent", "uncertain"), seconds=30)
            assert returns()[0]["phase"] == "retained_unsent", returns()
            # The production state #1510 repaired: a known unsent return that a
            # generic settlement had labelled uncertain. The owner's explicit
            # pause and resume settles it back, and the next attempt delivers.
            paused = j.read("heartbeat", "pause")["result"]
            seed_label("uncertain")
            assert returns()[0]["phase"] == "uncertain"
            j.read("heartbeat", "resume", str(paused["generation"]))
            j.wait(lambda: returns()[0]["phase"] != "uncertain", seconds=30)
            j.wait(lambda: entries(internal=True, step="completed"), seconds=120)
            # Not stuck: a later batch of new progress is offered and delivered.
            j.answer_worker(8, "Beta found one mismatch and is rechecking.", finish=False, phase="commentary",
                            item="beta-progress-2")
            j.wait(lambda: len(entries(internal=True, step="completed")) == 2, seconds=120)
        except AssertionError:
            import os
            for stream in (j.process.stdout, j.process.stderr):
                os.set_blocking(stream.fileno(), False)
                try:
                    print("gateway", os.read(stream.fileno(), 65536).decode(errors="replace")[-3000:], file=sys.stderr)
                except BlockingIOError:
                    pass
            print("returns", returns(), file=sys.stderr)
            print("worker", log.read_text() if log.exists() else None, file=sys.stderr)
            raise
        refused, = entries(internal=True, step="console_unit_start_failed")
        first, second = entries(internal=True, step="completed")
        assert first["return"] == refused["return"], "the refused return itself was delivered by a later attempt"
        assert "attempt 1" in refused["text"] and "attempt 1" not in first["text"], first["text"][:200]
        assert second["return"] != first["return"] and second["offers"] != first["offers"], "a new batch, not a repeat"
        time.sleep(5)
        delivered = [e["return"] for e in entries(internal=True, step="completed")]
        assert len(delivered) == len(set(delivered)) == 2, "each return delivered once"
        print("PASS Claude-served general: an attention return refused before any native write stayed unsent, "
              "its owner-resumed label recovered, it was delivered once by a later attempt, and a later batch was not blocked")
    finally:
        j.close()


if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    run(str(Path(sys.argv[1]).resolve()))
