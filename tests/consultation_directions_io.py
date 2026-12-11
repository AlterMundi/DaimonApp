#!/usr/bin/env python3
"""J4 (core-spec §2.1, review B3): a consultation in both directions.

Codex → Claude: a Codex-served topic consults a Claude-served topic, closes its
own turn while waiting, and answers the human original once when the return
arrives after that turn closed. Claude → Codex: the same with the roles
swapped. In both, the consulted side works once, its result closes only the
consultation, and the human original that the caller owns gets exactly one
answer on its own surface (the web conversation, DaimonApp without Telegram).
The Codex app server, the Claude worker and the Matrix host are synthetic;
zero model calls.
"""
import json
from pathlib import Path
import sys
import uuid

import continuity_observation
from conversation_routing_io import CanonicalRouting

BEING = "dm:being:v1:" + "A" * 43
BODY = "embodiment:fixture"
WORKER = r"""
import json
import pathlib
import sys
import time

log, release = map(pathlib.Path, sys.argv[1:3])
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


def send(kind, **fields):
    print(json.dumps(dict(ids, type=kind, **fields)), flush=True)


def receive():
    return json.loads(sys.stdin.readline())


def requests():
    line = next((l for l in text.splitlines() if l.startswith("Addressed requests: ")), None)
    return json.loads(line.split(": ", 1)[1]) if line else []


def result(body, complete=True):
    asked = requests()
    # A return covers the instruction this session deferred while it waited.
    deferred = log.with_suffix(".deferred")
    covered = [packet["inputId"]] + (json.loads(deferred.read_text()) if complete and deferred.exists() else [])
    if not complete:
        deferred.write_text(json.dumps([packet["inputId"]]))
    claim = {"requests": asked, "covered": covered, "completed": asked if complete else []}
    if not complete:
        claim["deferred"] = [packet["inputId"]]
    return body + "\n<daimon-result>" + json.dumps(claim) + "</daimon-result>"


send("prepare_submission", nativeSessionId=native, workspace=packet["workspace"],
     sessionScope="a" * 64, inputAcceptance=True)
decision = receive()
assert decision["committed"], decision
if decision.get("observeAcceptance"):
    send("input_accepted", nativeSessionId=native)
entry = {"input": packet["inputId"], "native": native, "text": text, "controller": packet.get("controller")}
if "Ask Beta to check the numbers." in text and "Beta finding" not in text:
    send("controller_call", nativeSessionId=native, callId=1, operation="session_request",
         arguments={"parent_instruction": packet["inputId"], "request_id": "claude-to-codex",
                    "selector": "Beta", "text": "Check the fixture numbers."})
    reply = receive()
    entry["reply"] = reply
    with log.open("a") as output:
        output.write(json.dumps(entry) + "\n")
    assert reply["type"] == "controller_reply" and reply["success"], reply
    body = result("Asked Beta; waiting for its finding.", complete=False)
elif "Beta finding" in text:
    with log.open("a") as output:
        output.write(json.dumps(entry) + "\n")
    body = result("Final answer using the Beta finding.")
else:
    with log.open("a") as output:
        output.write(json.dumps(entry) + "\n")
    deadline = time.monotonic() + 60
    while not release.exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    body = result("Alpha review: the numbers are consistent.")
send("outcome", outcome={"phase": "completed", "sessionId": native, "text": body})
"""


def journey_for(binary):
    journey = CanonicalRouting(binary)
    journey.continuity_round_trip = True  # M1: J4 ends with a continuity round trip (core-spec §2.1).
    journey.start()
    for topic in (1, 7, 8):
        journey.admit("Seed the synthetic topic.", topic=topic)
        journey.wait(lambda: journey.has("Initial goal turn delivered.", topic))
        journey.idle()
    journey.stop()
    worker = journey.root / "consult-worker.py"
    worker.write_text(WORKER)
    journey.claude_log = journey.root / "consult-claude.jsonl"
    journey.release = journey.root / "consult-release"
    host = journey.root / "consult-host.py"
    host.write_text("import json,sys\nassert sys.argv[1:] == ['--body-status']\nprint(" +
                    repr(json.dumps({"schema": "dm.runtime.status/v1", "integrity": "ok",
                         "being_ref": BEING, "manifest_hash": "a" * 64,
                         "local_origin": {"embodiment_id": BODY, "incarnation_id": "fixture"}})) + ")\n")
    args = [sys.executable, str(worker), str(journey.claude_log), str(journey.release)]
    config = journey.config.read_text().replace(
        "[interaction]\n", "[interaction]\ntelegram_projection=true\ntelegram_entry_projection=true\n", 1)
    config = config.replace("[telegram]\n", "[telegram]\nenabled=false\n", 1)
    config += journey.target_config.replace('name="Alpha"', 'name="Alpha"\nharness="claude"')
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
    journey.routing = True
    journey.allow_local_dependencies = True
    journey.start()
    journey.wait_control_socket(journey.socket)
    return journey


def claude_entries(journey, needle):
    log = journey.claude_log
    if not log.exists():
        return []
    return [e for e in map(json.loads, log.read_text().splitlines()) if needle in e["text"]]


def dispatch(journey, text, selector):
    binding = journey.read("presentation", "list", "0", "0")["result"]["binding"]
    original = str(uuid.uuid4())
    journey.read("input", "submit-human", json.dumps({"id": original, "binding": binding, "text": text}))
    journey.wait(lambda: journey.observe_outcome("conversation:" + original, 1) == "settled")
    result = journey.call("route-consult-" + selector, "dispatch", {
        "input_ref": original, "destinations": [{"selector": selector, "relation": "new", "requests": []}]})
    assert result["results"][0]["new_admission"], result
    return original


def web_results(journey, needle):
    page = journey.read("presentation", "list", "0", "0")["result"]
    return [i for i in page["items"] if needle in json.dumps(i)]


def show_web(journey):
    page = journey.read("presentation", "list", "0", "0")["result"]
    for item in page["items"]:
        print("web", item.get("kind"), item.get("target"), json.dumps(item)[:300])


def beta_packets(journey):
    beta = continuity_observation.export(journey.binary, journey.root / "state.sqlite", 8)["contract"]["native"]["effective"]["session"]
    return beta, journey.worker_packets.get(beta, [])


def codex_to_claude(binary):
    journey = journey_for(binary)
    try:
        dispatch(journey, "Ask Alpha to review these numbers.", "Beta")
        journey.wait(lambda: journey.instructions(8) and journey.instructions(8)[0][1] == "accepted")
        beta, _ = beta_packets(journey)
        caller = next(send for selected, send in journey.clients.values() if selected == beta)

        def call(ident, op, args):
            caller({"id": ident, "method": "item/tool/call", "params": {
                "threadId": beta, "turnId": journey.workers[beta], "callId": ident,
                "tool": "interaction_controller", "arguments": {"operation": op, "arguments": args}}})
            journey.wait(lambda: ident in journey.tool_results)
            reply = journey.tool_results[ident]
            assert reply["success"], reply
            return json.loads(reply["contentItems"][0]["text"])

        parent, = [i for i in call("route-consult-parent", "coordination_inputs", {})["inputs"]
                   if i["eligible_coordination_parent"]]
        admitted = call("route-consult-admit", "session_request", {
            "parent_instruction": parent["instruction"], "request_id": "codex-to-claude",
            "selector": "Alpha", "text": "Review the fixture numbers."})
        assert admitted.get("new_admission"), admitted
        journey.wait(lambda: claude_entries(journey, "Review the fixture numbers."))
        # The caller's initial turn closes before the return arrives.
        journey.answer_worker(8, "Asked Alpha; waiting for its review.", complete=False)
        # Fixture synchronization only: the caller's turn has ended.
        journey.wait(lambda: not journey.observe_running(8))
        before = len(beta_packets(journey)[1])
        journey.release.write_text("go")
        journey.wait(lambda: any("Alpha review" in json.dumps(p) for p in beta_packets(journey)[1][before:]),
                     seconds=60)
        journey.answer_worker(8, "Final answer using the Alpha review.")
        try:
            journey.wait(lambda: web_results(journey, "Final answer using the Alpha review."), seconds=60)
        except AssertionError:
            show_web(journey)
            raise
        assert len(claude_entries(journey, "Review the fixture numbers.")) == 1, "the consulted side works once"
        returns = [p for p in beta_packets(journey)[1] if "Alpha review" in json.dumps(p)]
        assert len(returns) == 1, "the consultation returns once"
        assert len(web_results(journey, "Final answer using the Alpha review.")) == 1, "one answer to the human"
        print("PASS consultation Codex → Claude: one consulted run, one return after the caller's turn closed, "
              "one answer on the human original's web surface")
    finally:
        journey.close()


def claude_to_codex(binary):
    journey = journey_for(binary)
    try:
        dispatch(journey, "Ask Beta to check the numbers.", "Alpha")
        journey.wait(lambda: claude_entries(journey, "Ask Beta to check the numbers."), seconds=60)
        asked, = claude_entries(journey, "Ask Beta to check the numbers.")
        assert asked["controller"] is True and asked["reply"]["success"], asked
        journey.wait(lambda: journey.instructions(8) and journey.instructions(8)[-1][1] == "accepted", seconds=60)
        beta, packets = beta_packets(journey)
        assert any("Check the fixture numbers." in json.dumps(p) for p in packets), packets
        journey.answer_worker(8, "Beta finding: the totals match.")
        journey.wait(lambda: claude_entries(journey, "Beta finding"), seconds=60)
        try:
            journey.wait(lambda: web_results(journey, "Final answer using the Beta finding."), seconds=60)
        except AssertionError:
            show_web(journey)
            raise
        assert len([p for p in beta_packets(journey)[1] if "Check the fixture numbers." in json.dumps(p)]) == 1
        assert len(claude_entries(journey, "Beta finding")) == 1, "the consultation returns once"
        assert len(web_results(journey, "Final answer using the Beta finding.")) == 1, "one answer to the human"
        print("PASS consultation Claude → Codex: one consulted run, one return after the caller's turn closed, "
              "one answer on the human original's web surface")
    finally:
        journey.close()


if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    binary = str(Path(sys.argv[1]).resolve())
    selected = sys.argv[2:] or ["codex_to_claude", "claude_to_codex"]
    for case in selected:
        globals()[case](binary)
