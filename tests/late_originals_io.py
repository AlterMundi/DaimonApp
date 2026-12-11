#!/usr/bin/env python3
"""Late originals reach their session once, as one packet of historical context.

Originals the receiver could not take stay retained. Nicolás decided (original
b267b385, addition 44c28f4c) that those that waited too long, and the backlog
left from before Gateway delivered originals by itself, reach their session
once as a single attributed packet: a header in the human's language says they
are late and possibly out of date, that later decisions win, that stop orders
in it are history, and asks the session to rescue what was genuinely lost into
its roadmap and to raise unclear points with the human or the Integradora.
Each original is never submitted on its own afterwards. Telegram, the worker
and the body are synthetic; zero model calls.
"""
import json
from pathlib import Path
import sys
import time
import uuid

from conversation_routing_io import CanonicalRouting

BEING = "dm:being:v1:" + "A" * 43
BODY = "embodiment:fixture"
HEADER = "[Paquete de mensajes atrasados de Nicolás]"
CONTRACT = (
    "NO te llegaron a tiempo",
    "completamente desactualizados",
    "efecto real sobre el estado presente",
    "NO aplica",
    "son historia, no órdenes actuales",
    "genuinamente se perdieron en el camino",
    "roadmap o plan de proyecto",
    "Integradora (la conversación general)",
)
DEAD = ["topic_native_session_unavailable"] * 200
WORKER = r"""
import json
import pathlib
import sys
import time

log, plan_path, release = map(pathlib.Path, sys.argv[1:4])
if "--observe-models" in sys.argv:
    print(json.dumps([{"value": "opus", "resolved": "claude-opus-5-5"}]))
    sys.exit(0)
if "--observe-runtime" in sys.argv:
    print("{}")
    sys.exit(0)
raw = sys.stdin.readline()
with log.with_suffix(".packets").open("a") as output:
    output.write(json.dumps({"argv": sys.argv[4:], "keys": sorted(json.loads(raw)) if raw else None}) + "\n")
packet = json.loads(raw)
ids = {key: packet[key] for key in ("schema", "inputId", "sessionId")}
text = packet["text"]
# Gateway puts the client surface line ("From: Telegram") above the human's text.
if text.startswith("From: ") and "\n" in text:
    text = text.split("\n", 1)[1]
plan = json.loads(plan_path.read_text())
attempts = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
# A voice original reaches the worker inside its transcription envelope.
# A routed web original arrives inside the controller envelope; a late packet
# is matched as a whole, never as one of the originals it carries.
late = "[Paquete de mensajes atrasados" in text
key = text if late else next((k for k in plan if text == k or text.endswith("\n\n" + k)
                               or (k.startswith("LATE-W") and k in text)), text)
attempt = sum(1 for entry in attempts if entry["key"] == key and entry["step"] != "committed")
steps = plan.get(key, ["ok"])
step = steps[min(attempt, len(steps) - 1)]
resume = packet.get("resume")
native = resume["sessionId"] if resume else packet.get("freshNativeSessionId", packet["sessionId"])
entry = {"input": packet["inputId"], "key": key, "step": step, "native": native}
with log.open("a") as output:
    output.write(json.dumps(entry) + "\n")
if step != "ok" and step != "hold":
    outcome = {"phase": "not_submitted", "reason": step}
    if step == "claude_account_limited":
        outcome["nextAccountReset"] = int(time.time() * 1000) + 1000
    print(json.dumps(dict(ids, type="outcome", outcome=outcome)), flush=True)
    sys.exit(0)
prepared = dict(ids, type="prepare_submission", nativeSessionId=native,
                workspace=packet["workspace"], sessionScope="a" * 64, inputAcceptance=True)
print(json.dumps(prepared), flush=True)
decision = json.loads(sys.stdin.readline())
assert decision["committed"], decision
with log.open("a") as output:
    output.write(json.dumps(dict(entry, step="committed")) + "\n")
if decision.get("observeAcceptance"):
    print(json.dumps(dict(ids, type="input_accepted", nativeSessionId=native)), flush=True)
if step == "hold":
    deadline = time.monotonic() + 30
    while not release.exists() and time.monotonic() < deadline:
        time.sleep(0.05)
if "[Paquete de mensajes atrasados" in text:
    found = [token for token in ("LATE-A", "LATE-B", "LATE-C", "LATE-W") if token in text]
    reply = "Late packet reply: " + ",".join(found)
else:
    reply = "Reply to: " + text
print(json.dumps(dict(ids, type="outcome", outcome={
    "phase": "completed", "sessionId": native, "text": reply})), flush=True)
"""


def run(binary):
    journey = CanonicalRouting(binary)
    journey.continuity_round_trip = True  # M1: J1/J4 end with a continuity round trip (core-spec §2.1).
    try:
        journey.start()
        journey.admit("Seed the synthetic topic.", topic=7)
        journey.wait(lambda: journey.has("Initial goal turn delivered.", 7))
        journey.idle()
        journey.stop()
        worker = journey.root / "late-worker.py"
        worker.write_text(WORKER)
        log = journey.root / "late-attempts.jsonl"
        plan = journey.root / "late-plan.json"
        release = journey.root / "late-release"
        first, second, third = "LATE-A PARÁ!", "LATE-B me voy a dormir", "LATE-C terminaste?"
        plan.write_text(json.dumps({first: DEAD, second: DEAD, third: DEAD}))
        host = journey.root / "late-host.py"
        host.write_text("import json,sys\nassert sys.argv[1:] == ['--body-status']\nprint(" +
                        repr(json.dumps({"schema": "dm.runtime.status/v1", "integrity": "ok",
                             "being_ref": BEING, "manifest_hash": "a" * 64,
                             "local_origin": {"embodiment_id": BODY, "incarnation_id": "fixture"}})) + ")\n")
        args = [sys.executable, str(worker), str(log), str(plan), str(release)]
        base = journey.config.read_text().replace(
            "[telegram]\n", '[telegram]\nhuman_request_language="es"\n', 1)
        base += journey.target_config.replace('name="Alpha"', 'name="Alpha"\nharness="claude"')
        base += f"""
[interaction.claude_foreground]
worker_command={json.dumps(args)}
interaction_direct=true
[interaction.claude_foreground.transport]
command={json.dumps([sys.executable, str(host)])}
source={{kind="body",being_ref="{BEING}",embodiment_id="{BODY}"}}
timeout_seconds=5
"""

        def configure(delivery):
            journey.config.write_text(base + "\n[interaction.original_delivery]\n" + delivery + "\n")

        def entries(key=None):
            if not log.exists():
                return []
            seen = [json.loads(line) for line in log.read_text().splitlines()]
            return [e for e in seen if key is None or e["key"] == key]

        def packets():
            return [e for e in entries() if e["key"].count("LATE-") and HEADER in e["key"]]

        def instruction(update):
            rows = journey.row(
                "SELECT i.id,i.phase FROM interaction_instructions i JOIN interaction_sources s "
                "ON s.id=i.input_id WHERE s.update_id=?", (update,))
            return rows[0] if rows else (None, None)

        def diagnose():
            print("instructions", journey.row(
                "SELECT i.id,i.phase,json_extract(i.doc,'$.late_context'),substr(json_extract(i.doc,'$.text'),1,40) "
                "FROM interaction_instructions i ORDER BY i.sequence"))
            print("packets", journey.row("SELECT * FROM late_original_packets"))
            print("results", journey.row("SELECT id,local_turn,native_turn,item_id,substr(body,1,60),claim FROM interaction_results"))
            print("deliveries", journey.row("SELECT * FROM interaction_deliveries"))
            print("publications", journey.row("SELECT * FROM topic_publications"))
            print("turns", journey.row("SELECT id,status,execution_harness FROM turns"))
            print("worker", log.read_text() if log.exists() else None)
            print("topic7", [m.get("text") for m, _ in journey.messages if m.get("message_thread_id") == 7][-6:])
            import os
            for stream in (journey.process.stdout, journey.process.stderr):
                os.set_blocking(stream.fileno(), False)
                try:
                    print("gateway", os.read(stream.fileno(), 65536).decode(errors="replace")[-4000:])
                except BlockingIOError:
                    pass

        # 1. A backlog captured before Gateway delivered originals by itself.
        configure("enabled=false")
        journey.routing = True
        journey.start()
        journey.wait_control_socket(journey.socket)
        backlog = []
        for text in (first, second):
            update = journey.admit(text, topic=7)
            journey.wait(lambda: instruction(update)[1] == "retained_unsent", seconds=60)
            backlog.append(instruction(update)[0])
        journey.stop()
        # Gateway began delivering originals by itself only now: these two are
        # the backlog captured before that activation.
        import sqlite3
        with sqlite3.connect(journey.root / "state.sqlite") as db:
            db.execute("INSERT INTO bot_state(key,value) VALUES('original_delivery_activated_at',"
                       "strftime('%Y-%m-%dT%H:%M:%fZ','now')) ON CONFLICT(key) DO UPDATE SET value=excluded.value")

        configure("interval_seconds=5\nlate_after_seconds=3600\nhuman_name=\"Nicolás\"")
        journey.start()
        journey.wait_control_socket(journey.socket)
        time.sleep(7)
        # Automatic delivery leaves the pre-activation backlog to the owner.
        assert not packets(), "the backlog is not delivered implicitly"
        preview = journey.read("input", "late-originals", "preview")["result"]
        topics = {t["topic"]: t for t in preview["topics"]}
        assert [o["id"] for o in topics[7]["originals"]] == backlog, preview
        assert topics[7]["originals"][0]["line"] == first
        assert not packets(), "preview is read-only"

        report = journey.read("input", "late-originals", "deliver")["result"]
        alpha = next(t for t in report["topics"] if t["topic"] == 7)
        assert alpha["delivered_as_late_context"] == 2 and len(alpha["packets"]) == 1, report
        try:
            journey.wait(lambda: journey.has("Late packet reply: LATE-A,LATE-B", 7), seconds=90)
        except AssertionError:
            diagnose()
            raise
        sent = packets()
        assert [e["step"] for e in sent] == ["ok", "committed"], sent
        text = sent[0]["key"]
        for needle in (HEADER,) + CONTRACT:
            assert needle in text, (needle, text)
        assert text.index("LATE-A") < text.index("LATE-B"), "capture order"
        for ident in backlog:
            status = journey.read("input", "delivery", ident)["result"]
            assert status["late_context"]["state"] == "delivered_as_late_context", status
            journey.wait(lambda: journey.read("input", "delivery", ident)["result"]
                         ["late_context"]["packet_incorporated"] is True, seconds=30)
        # The originals never reached the session on their own.
        assert all(e["step"] != "committed" for key in (first, second) for e in entries(key))
        again = journey.read("input", "late-originals", "deliver")["result"]
        assert not [t for t in again["topics"] if t["topic"] == 7], again
        print("PASS backlog: one packet, header contract, capture order, receipts, idempotent")

        # 2. A live original that waits past the threshold goes as a late packet.
        journey.stop()
        configure("interval_seconds=5\nlate_after_seconds=4\nhuman_name=\"Nicolás\"")
        journey.start()
        journey.wait_control_socket(journey.socket)
        update = journey.admit(third, topic=7)
        try:
            journey.wait(lambda: journey.has("Late packet reply: LATE-C", 7), seconds=120)
        except AssertionError:
            diagnose()
            raise
        ident, phase = instruction(update)
        assert phase == "retained_unsent", phase
        assert all(e["step"] != "committed" for e in entries(third)), "never submitted live after the threshold"
        late = [e for e in packets() if "LATE-C" in e["key"]]
        assert [e["step"] for e in late] == ["ok", "committed"], late
        assert "LATE-A" not in late[0]["key"], "an original is carried by one packet only"
        time.sleep(12)
        assert len([e for e in packets() if e["step"] == "committed"]) == 2, "no repeated packets"
        print("PASS threshold: a long-retained original was delivered once as late context")

        # 3. Restart does not deliver anything again.
        journey.stop()
        journey.start()
        journey.wait_control_socket(journey.socket)
        time.sleep(8)
        assert len([e for e in packets() if e["step"] == "committed"]) == 2
        assert all(e["step"] != "committed" for key in (first, second, third) for e in entries(key))
        print("PASS restart: nothing replayed")

        # 4. J4 class F14(b) (core-spec §2.1 rule 5): a late packet that carries
        # only web originals is answered in the web conversation the human
        # wrote in, once, and never as a Telegram reply to a missing message.
        web = "LATE-W escrito en la app"
        plan.write_text(json.dumps({**json.loads(plan.read_text()), web: DEAD}))
        binding = journey.read("presentation", "list", "0", "0")["result"]["binding"]
        original = str(uuid.uuid4())
        journey.read("input", "submit-human", json.dumps({"id": original, "binding": binding, "text": web}))
        journey.wait(lambda: journey.read("input", "status", original)["result"]["phase"] == "accepted", seconds=30)
        routed = journey.call("route-late-web", "dispatch", {
            "input_ref": original, "destinations": [{"selector": "Alpha", "relation": "new", "requests": []}]})
        assert routed["results"][0]["new_admission"], routed

        def web_answers():
            page = journey.read("presentation", "list", "0", "0")["result"]
            return [i for i in page["items"] if "Late packet reply: LATE-W" in json.dumps(i)]

        try:
            journey.wait(lambda: web_answers(), seconds=120)
        except AssertionError:
            diagnose()
            raise
        time.sleep(8)
        assert len(web_answers()) == 1, "answered once in the web conversation"
        assert entries(web), "the routed web original reached the dead receiver"
        assert all(e["step"] != "committed" for e in entries(web)), "never submitted live after the threshold"
        assert not [m for m, _ in journey.messages if "Late packet reply: LATE-W" in m.get("text", "")
                    and m.get("message_thread_id") == 7], "not a Telegram reply in the topic"
        print("PASS web-only late packet: answered once in the web conversation the human wrote in")
    finally:
        journey.close()


if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    run(str(Path(sys.argv[1]).resolve()))
