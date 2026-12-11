#!/usr/bin/env python3
"""Gateway delivers every paired human original without human action.

A synthetic Claude worker refuses the original before native submission the
way a dead receiver does (unavailable session, a held console unit name, all
accounts exhausted). Gateway retains the original, restores the receiver and
delivers the same original through the ordinary path; the human never resends
anything. A busy receiver is never interrupted, and a definite Telegram 429 on
the reply is projected again. Telegram, the worker and the body are synthetic;
zero model calls.
"""
import io
import json
import math
from pathlib import Path
import struct
import sys
import time
import wave

from conversation_routing_io import CanonicalRouting

BEING = "dm:being:v1:" + "A" * 43
BODY = "embodiment:fixture"
RESTORING = "Gateway la está restableciendo"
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
surface = None
if text.startswith("From: ") and "\n" in text:
    surface, text = text.split("\n", 1)
plan = json.loads(plan_path.read_text())
attempts = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
# A voice original reaches the worker inside its transcription envelope.
key = next((k for k in plan if text == k or text.endswith("\n\n" + k)), text)
attempt = sum(1 for entry in attempts if entry["key"] == key and entry["step"] != "committed")
steps = plan.get(key, ["ok"])
step = steps[min(attempt, len(steps) - 1)]
resume = packet.get("resume")
native = resume["sessionId"] if resume else packet.get("freshNativeSessionId", packet["sessionId"])
entry = {"input": packet["inputId"], "key": key, "step": step, "native": native, "surface": surface}
with log.open("a") as output:
    output.write(json.dumps(entry) + "\n")
if step not in ("ok", "hold", "long", "vanish"):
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
if step == "vanish":
    # The native write happened; the worker dies before its outcome.
    sys.exit(0)
reply = "Reply to: " + text
if step == "long":
    reply += "".join(f"\n\nParagraph {index}: " + "y" * 600 for index in range(16))
print(json.dumps(dict(ids, type="outcome", outcome={
    "phase": "completed", "sessionId": native, "text": reply})), flush=True)
"""


VOICE_TEXT = "Voice note after the dead receiver."


def audio(frames=3200):
    target = io.BytesIO()
    with wave.open(target, "wb") as wav:
        wav.setparams((1, 2, 16000, 0, "NONE", "not compressed"))
        wav.writeframes(b"".join(struct.pack("<h", int(5000 * math.sin(2 * math.pi * 440 * i / 16000)))
                                 for i in range(frames)))
    return target.getvalue()


def run(binary):
    journey = CanonicalRouting(binary)
    journey.continuity_round_trip = True  # M1: J1 ends with a continuity round trip (core-spec §2.1).
    try:
        journey.start()
        for topic in (1, 7):
            journey.admit("Seed the synthetic topic.", topic=topic)
            journey.wait(lambda: journey.has("Initial goal turn delivered.", topic))
            journey.idle()
        journey.stop()
        worker = journey.root / "delivery-worker.py"
        worker.write_text(WORKER)
        log = journey.root / "delivery-attempts.jsonl"
        plan = journey.root / "delivery-plan.json"
        release = journey.root / "delivery-release"
        plan.write_text("{}")
        host = journey.root / "delivery-host.py"
        stall = journey.root / "delivery-host-stall"
        host.write_text("import json,pathlib,sys,time\nassert sys.argv[1:] == ['--body-status']\n"
                        f"if pathlib.Path({str(stall)!r}).exists(): time.sleep(60)\nprint(" +
                        repr(json.dumps({"schema": "dm.runtime.status/v1", "integrity": "ok",
                             "being_ref": BEING, "manifest_hash": "a" * 64,
                             "local_origin": {"embodiment_id": BODY, "incarnation_id": "fixture"}})) + ")\n")
        args = [sys.executable, str(worker), str(log), str(plan), str(release)]
        recognizer = journey.root / "delivery-asr.py"
        recognizer.write_text("import json\nprint(json.dumps({'text': " + repr(VOICE_TEXT) + ", 'final': True}))\n")
        config = journey.config.read_text()
        config += journey.target_config.replace('name="Alpha"', 'name="Alpha"\nharness="claude"')
        config += f"""
[interaction.original_delivery]
interval_seconds=5
[voice]
transcriber_label="synthetic ASR"
transcription_command={json.dumps([sys.executable, str(recognizer)])}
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
        journey.start()
        journey.wait_control_socket(journey.socket)

        def entries(text):
            if not log.exists():
                return []
            return [e for e in map(json.loads, log.read_text().splitlines()) if e["key"] == text]

        def instruction(update):
            rows = journey.row(
                "SELECT i.id,i.phase FROM interaction_instructions i JOIN interaction_sources s "
                "ON s.id=i.input_id WHERE s.update_id=?", (update,))
            return rows[0] if rows else (None, None)

        def diagnose(update):
            print("updates", journey.row("SELECT update_id,status,turn_id FROM incoming_updates WHERE update_id>=?", (update,)))
            print("instructions", journey.row(
                "SELECT i.phase,json_extract(i.doc,'$.preparation_failure'),json_extract(i.doc,'$.local_turn') "
                "FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id WHERE s.update_id=?", (update,)))
            print("turns", journey.row("SELECT id,session_id,status,execution_harness,native_thread_id FROM turns ORDER BY id DESC LIMIT 5"))
            print("recovery", journey.row("SELECT key,value FROM bot_state WHERE key LIKE 'original_delivery%'"))
            print("worker", log.read_text() if log.exists() else None)
            packets = log.with_suffix(".packets")
            print("packets", packets.read_text() if packets.exists() else None)
            print("topic7", [m.get("text") for m, _ in journey.messages if m.get("message_thread_id") == 7])
            import os
            for stream in (journey.process.stdout, journey.process.stderr):
                os.set_blocking(stream.fileno(), False)
                try:
                    print("gateway", os.read(stream.fileno(), 65536).decode(errors="replace")[-4000:])
                except BlockingIOError:
                    pass

        def human_messages():
            return sum(1 for u in journey.row("SELECT payload_json FROM incoming_updates")
                       if json.loads(u[0]).get("message", {}).get("from", {}).get("id") == 100)

        cases = (
            ("dead receiver", ["topic_native_session_unavailable", "ok"]),
            ("held console unit name", ["console_unit_start_failed", "console_unit_start_failed", "ok"]),
            ("all accounts exhausted", ["claude_account_limited", "ok"]),
        )
        for label, steps in cases:
            text = f"Please answer after the {label}."
            plan.write_text(json.dumps({**json.loads(plan.read_text()), text: steps}))
            sent_by_human = human_messages()
            update = journey.admit(text, topic=7)
            try:
                journey.wait(lambda: journey.has("Reply to: " + text, 7), seconds=120)
            except AssertionError:
                diagnose(update)
                raise
            ident, phase = instruction(update)
            assert phase == "accepted", (label, phase)
            seen = entries(text)
            assert [e["step"] for e in seen] == steps + ["committed"], (label, seen)
            # The Claude worker is told where the human wrote from, on every attempt.
            assert {e.get("surface") for e in seen if e["step"] != "committed"} == {"From: Telegram"}, seen
            # One original, one native submission: the refused attempts never reached Claude.
            assert sum(e["step"] == "committed" for e in seen) == 1
            assert len({e["input"] for e in seen}) == 1
            assert human_messages() == sent_by_human + 1, "the human never resent anything"
            status = journey.read("input", "delivery", ident)["result"]
            assert status["reception"]["retained"] is True
            assert status["incorporation"]["state"] == "verified", status
            assert status["publication"]["state"] == "published", status
            assert status["gateway_recovery"]["attempts"] == len(steps) - 1, status
            restoring = [m for m, _ in journey.messages if RESTORING in m.get("text", "")
                         and m.get("message_thread_id") == 7]
            assert len(restoring) <= len(cases), "the retained notice is not repeated per retry"
            print(f"PASS {label}: retained, restored and answered without human action")

        # A voice original takes the same path once it is transcribed.
        plan.write_text(json.dumps({**json.loads(plan.read_text()),
                                    VOICE_TEXT: ["topic_native_session_unavailable", "ok"]}))
        journey.media_files = {"note.wav": audio()}
        update = journey.admit(topic=7, message_fields={"voice": {"file_id": "note.wav", "mime_type": "audio/wav"}})
        try:
            journey.wait(lambda: any(m.get("text", "").startswith("Reply to: ") and VOICE_TEXT in m.get("text", "")
                                     for m, _ in journey.messages), seconds=120)
        except AssertionError:
            diagnose(update)
            raise
        assert [e["step"] for e in entries(VOICE_TEXT)] == ["topic_native_session_unavailable", "ok", "committed"]
        ident, phase = instruction(update)
        assert phase == "accepted"
        assert journey.read("input", "delivery", ident)["result"]["gateway_recovery"]["attempts"] == 1
        print("PASS voice original: transcribed, retained, restored and answered without human action")

        # A busy receiver is not interrupted; the next original waits its turn.
        busy, after = "Long running work.", "Message while busy."
        plan.write_text(json.dumps({**json.loads(plan.read_text()), busy: ["hold"]}))
        journey.admit(busy, topic=7)
        journey.wait(lambda: [e["step"] for e in entries(busy)] == ["hold", "committed"])
        journey.admit(after, topic=7)
        time.sleep(3)
        assert not journey.has("Reply to: " + busy, 7)
        release.write_text("done")
        journey.wait(lambda: journey.has("Reply to: " + busy, 7) and journey.has("Reply to: " + after, 7),
                     seconds=60)
        assert [e["step"] for e in entries(busy)] == ["hold", "committed"]
        print("PASS busy receiver: no interruption; the later original was delivered after it")

        # A definite Telegram 429 on the reply is projected again.
        limited = "Answer through a rate limit."
        refused = []

        def rate_limit(payload):
            if payload.get("text", "").startswith("Reply to: " + limited) and not refused:
                refused.append(payload)
                return {"ok": False, "error_code": 429, "description": "Too Many Requests: retry after 1",
                        "parameters": {"retry_after": 1}}
            return None

        journey.before_send_message_reply = rate_limit
        update = journey.admit(limited, topic=7)
        journey.wait(lambda: instruction(update)[0] is not None)
        ident, _ = instruction(update)

        def published():
            status = journey.read("input", "delivery", ident)["result"]
            return status["publication"]["state"] == "published"

        journey.wait(lambda: refused and published(), seconds=60)
        # The fixture records the refused request too: one refusal, one projection.
        sends = [m for m, _ in journey.messages if m.get("text", "").startswith("Reply to: " + limited)]
        assert len(sends) == 2, sends
        assert journey.row("SELECT count(*) FROM interaction_deliveries WHERE phase='reserved'") == [(0,)]
        assert [e["step"] for e in entries(limited)] == ["ok", "committed"]
        print("PASS reply publication: a definite 429 was projected again once, without re-running the turn")
        journey.before_send_message_reply = lambda payload: None

        # A multipart reply whose second part's acknowledgement is lost: the
        # visible part is not repeated and the delivery is not marked complete.
        multipart = "Answer in several parts."
        plan.write_text(json.dumps({**json.loads(plan.read_text()), multipart: ["long"]}))
        lost = []

        def lose_second(payload):
            text = payload.get("text", "")
            if "Paragraph" in text and not text.startswith("Reply to: ") and not lost:
                lost.append(payload)
                return False
            return None

        journey.before_send_message_reply = lose_second
        update = journey.admit(multipart, topic=7)
        journey.wait(lambda: lost, seconds=60)
        ident, _ = instruction(update)

        def publication():
            return journey.read("input", "delivery", ident)["result"]

        journey.wait(lambda: publication()["publication"]["state"] == "uncertain", seconds=30)
        time.sleep(6)
        status = publication()
        assert status["publication"]["state"] == "uncertain", status
        assert status["next_action"] == "publication_uncertain_not_repeated", status
        lost_text = lost[0]["text"]
        assert sum(1 for m, _ in journey.messages if m.get("text") == lost_text) == 1, "the uncertain part is never repeated"
        heads = [m for m, _ in journey.messages if m.get("text", "").startswith("Reply to: " + multipart)]
        assert len(heads) == 1, heads
        assert [e["step"] for e in entries(multipart)] == ["long", "committed"]
        journey.before_send_message_reply = lambda payload: None
        print("PASS multipart reply: a lost acknowledgement leaves the delivery uncertain, never complete or repeated")

        # J1 (core-spec §2.1, review B2): the acknowledgement of the LAST
        # published part is lost, then Gateway restarts. The native result and
        # the delivery are separate: that delivery stays uncertain and its parts
        # are never repeated, the turn is not run again, and the conversation
        # keeps admitting and answering originals.
        final = "Answer in several parts, last one unconfirmed."
        plan.write_text(json.dumps({**json.loads(plan.read_text()), final: ["long"]}))
        lost_last = []

        def lose_last(payload):
            text = payload.get("text", "")
            if "Paragraph 15:" in text and not lost_last:
                lost_last.append(payload)
                return False
            return None

        journey.before_send_message_reply = lose_last
        update = journey.admit(final, topic=7)
        journey.wait(lambda: lost_last, seconds=60)
        ident, _ = instruction(update)
        journey.wait(lambda: journey.read("input", "delivery", ident)["result"]["publication"]["state"] == "uncertain",
                     seconds=30)
        journey.before_send_message_reply = lambda payload: None
        journey.stop()
        journey.start()
        journey.wait_control_socket(journey.socket)
        time.sleep(8)
        status = journey.read("input", "delivery", ident)["result"]
        try:
            assert status["publication"]["state"] == "uncertain", status
            assert status["incorporation"]["state"] == "verified", status
            last_text = lost_last[0]["text"]
            assert sum(1 for m, _ in journey.messages if m.get("text") == last_text) == 1, "never repeated"
            assert len([m for m, _ in journey.messages if m.get("text", "").startswith("Reply to: " + final)]) == 1
            assert [e["step"] for e in entries(final)] == ["long", "committed"], "the turn is not run again"
            after = "A new original after the restart."
            journey.admit(after, topic=7)
            journey.wait(lambda: journey.has("Reply to: " + after, 7), seconds=60)
        except AssertionError:
            diagnose(update)
            raise
        print("PASS last part unconfirmed across a restart: delivery uncertain, turn not rerun, topic serves again")

        # J9 class F11 (core-spec §2.1 rule 5): the Matrix host stalls on the
        # body-status call at turn start. The turn still starts and completes
        # with the body last authenticated for this being and embodiment.
        stall.write_text("stall")
        stalled = "Answer while the Matrix host is silent."
        started = time.monotonic()
        update = journey.admit(stalled, topic=7)
        try:
            journey.wait(lambda: journey.has("Reply to: " + stalled, 7), seconds=50)
        except AssertionError:
            diagnose(update)
            raise
        finally:
            stall.unlink()
        assert [e["step"] for e in entries(stalled)] == ["ok", "committed"]
        # The answer waited out the host's deadline: the stalled call was made.
        assert time.monotonic() - started >= 4
        print(f"PASS stalled Matrix host: the turn ran and answered in {time.monotonic() - started:.0f} s without the body-status reply")

        # The worker dies after the native write, before its outcome. Gateway
        # keeps the original, says what happened and never replays it.
        vanished = "Answer even if the worker dies."
        plan.write_text(json.dumps({**json.loads(plan.read_text()), vanished: ["vanish", "ok"]}))
        update = journey.admit(vanished, topic=7)
        journey.wait(lambda: instruction(update)[1] == "uncertain", seconds=60)
        ident, _ = instruction(update)
        status = journey.read("input", "delivery", ident)["result"]
        assert status["failure"]["certainty"] in ("accepted", "possibly_submitted"), status
        assert status["failure"]["stage"] in ("native_turn", "native_submission"), status
        assert status["next_action"] in ("recover_native_reply_without_replay", "kept_uncertain_never_replayed"), status
        try:
            journey.wait(lambda: any("No lo reenv" in m.get("text", "") or "not resent" in m.get("text", "")
                                     for m, _ in journey.messages if m.get("message_thread_id") == 7), seconds=30)
        except AssertionError:
            diagnose(update)
            raise
        bubbles = [m.get("text") for m, _ in journey.messages if "/interaction" in m.get("text", "")]
        assert not bubbles, bubbles
        time.sleep(12)
        assert [e["step"] for e in entries(vanished)] == ["vanish", "committed"], entries(vanished)
        print("PASS lost worker outcome: retained, explained once with its certainty, never replayed")
    finally:
        journey.close()


if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    run(str(Path(sys.argv[1]).resolve()))
