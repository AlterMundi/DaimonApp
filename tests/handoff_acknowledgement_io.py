#!/usr/bin/env python3
"""Exercise preliminary handoff, explicit clarification and native continuation."""
import json
from pathlib import Path
import sys
import uuid

from conversation_routing_io import CanonicalRouting

BEING = "dm:being:v1:" + "A" * 43
BODY = "embodiment:fixture"
QUESTION = "Which checkout should I use?"
CLARIFICATION = "Use the project checkout."
WORKER = r"""
import json
import pathlib
import sys

packet = json.loads(sys.stdin.readline())
ids = {key: packet[key] for key in ("schema", "inputId", "sessionId")}
ack = packet.get("handoffAcknowledgement") is True
automatic = sys.argv[2] == "automatic"
goose = packet["schema"].startswith("daimon-gateway.goose")
qwen = packet["schema"].startswith("daimon-gateway.qwen")
if goose:
    previous = packet["resumeNativeSessionId"]
    native = previous or "goose-native-handoff-fixture"
    native_fields = {"storeId": packet["storeId"]}
elif qwen:
    previous = packet["resume"]
    native = previous or packet["sessionId"]
    native_fields = {}
else:
    previous = packet.get("resume")
    native = previous["sessionId"] if previous else packet["freshNativeSessionId"]
    native_fields = {"sessionScope": "a"*64}
prepared = dict(ids, type="prepare_submission", nativeSessionId=native,
                workspace=packet["workspace"], **native_fields)
if ack:
    assert previous is None and "controller" not in packet
    prepared["handoffAcknowledgement"] = True
else:
    prepared["inputAcceptance"] = True
    assert previous
    assert ("paired_human_clarification" in packet["text"]) == (not automatic)
    assert ("Use the project checkout." in packet["text"]) == (not automatic)
print(json.dumps(prepared), flush=True)
decision = json.loads(sys.stdin.readline())
assert decision["committed"] and decision.get("handoffAcknowledgement", False) == ack
with pathlib.Path(sys.argv[1]).open("a") as output:
    output.write(json.dumps({"ack":ack,"input":packet["inputId"],"native":native,
                             "text":packet["text"]}) + "\n")
if ack:
    outcome = dict(phase="completed", sessionId=native, text="I can review the project.",
                   handoffAcknowledgement={"question":None if automatic else "Which checkout should I use?"})
else:
    if decision.get("observeAcceptance"):
        print(json.dumps(dict(ids, type="input_accepted", nativeSessionId=native)), flush=True)
    requests = json.loads(next(line.split(": ",1)[1] for line in packet["text"].splitlines()
                       if line.startswith("Addressed requests: ")))
    claim = {"requests": requests, "completed": requests, "covered": [packet["inputId"]]}
    outcome = dict(phase="completed", sessionId=native,
                   text="Synthetic work finished.\n<daimon-result>" + json.dumps(claim) + "</daimon-result>")
print(json.dumps(dict(ids, type="outcome", outcome=outcome)), flush=True)
"""


class CodexAcknowledgementJourney(CanonicalRouting):
    def handle_extra_rpc(self, message, send):
        method, params, ident = message.get("method"), message.get("params", {}), message.get("id")
        if method == "turn/startBoundedIfIdle":
            assert params["hostRestrictions"]["permissions"] == ":read-only"
            assert params["hostRestrictions"]["suppressHooks"] is True
            assert params["hostRestrictions"]["tools"] == [{"name": "interaction_controller", "namespace": None}]
            turn = params["turn"]
            assert turn["input"] == [] and turn["toolOutput"]["name"] == "handoff_acknowledgement"
            assert turn["outputSchema"]["required"] == ["message", "question"]
            assert json.loads(turn["toolOutput"]["output"])["request"] == "Review the fixture project."
            self.ack_native = turn["threadId"]
            self.ack_turn = "codex-read-only-fixture"
            send({"id": ident, "result": {"turn": {"id": self.ack_turn}}})
            self.broadcast(self.ack_native, "turn/started", {"turn": {"id": self.ack_turn}})
            self.ack_tool(send, "ack-read", "read_acknowledgement_file", "acknowledgement.txt")
            return True
        if method is None and ident in ("ack-read", "ack-deny"):
            result = message["result"]
            if ident == "ack-read":
                assert result["success"] and result["contentItems"][0]["text"] == "Checkout fixture."
                self.ack_tool(send, "ack-deny", "rename", "acknowledgement.txt")
            else:
                assert not result["success"]
                with self.exposures.open("a") as stream:
                    stream.write(json.dumps({"ack": True, "input": self.ack_turn, "native": self.ack_native}) + "\n")
                self.broadcast(self.ack_native, "item/completed", {"turnId": self.ack_turn, "item": {
                    "type": "agentMessage", "id": "ack-visible", "phase": "final_answer",
                    "text": json.dumps({"message": "I read the project file.", "question": QUESTION}),
                }})
                self.broadcast(self.ack_native, "turn/completed", {"turn": {
                    "id": self.ack_turn, "status": "completed",
                }})
            return True
        if method == "turn/start" and params.get("threadId") == getattr(self, "ack_native", None):
            text = "\n".join(item.get("text", "") for item in params["input"])
            if "Review the fixture project." in text:
                assert CLARIFICATION in text and "paired_human_clarification" in text
                assert params.get("outputSchema") is None
                instruction = next(line.removeprefix("Current instruction: ")
                                   for line in text.splitlines() if line.startswith("Current instruction: "))
                handled = super().handle_extra_rpc(message, send)
                assert handled
                with self.exposures.open("a") as stream:
                    stream.write(json.dumps({"ack": False, "input": instruction, "native": self.ack_native}) + "\n")
                requests = json.loads(next(line.removeprefix("Addressed requests: ")
                                           for line in text.splitlines() if line.startswith("Addressed requests: ")))
                self.answer_worker(7, "Synthetic work finished.\n<daimon-result>" + json.dumps({
                    "requests": requests, "completed": requests, "covered": [instruction],
                }) + "</daimon-result>")
                return True
        return super().handle_extra_rpc(message, send)

    def ack_tool(self, send, ident, operation, path):
        send({"id": ident, "method": "item/tool/call", "params": {
            "threadId": self.ack_native, "turnId": self.ack_turn, "callId": ident,
            "tool": "interaction_controller", "arguments": {"operation": operation, "arguments": {"path": path}},
        }})


def run(binary, *, telegram, harness="claude", automatic=False):
    journey = CodexAcknowledgementJourney(binary) if harness == "codex" else CanonicalRouting(binary)
    try:
        journey.start()
        for topic in (1, 7, 8):
            journey.admit("Seed the synthetic topic.", topic=topic)
            journey.wait(lambda: journey.has("Initial goal turn delivered.", topic))
            journey.idle()
        journey.stop()
        worker = journey.root / "ack-worker.py"
        worker.write_text(WORKER)
        log = journey.root / "ack-exposures.jsonl"
        host = journey.root / "ack-host.py"
        host.write_text("import json,sys\nassert sys.argv[1:] == ['--body-status']\nprint(" +
                        repr(json.dumps({"schema": "dm.runtime.status/v1", "integrity": "ok",
                             "being_ref": BEING, "manifest_hash": "a" * 64,
                             "local_origin": {"embodiment_id": BODY, "incarnation_id": "fixture"}})) + ")\n")
        config = journey.config.read_text().replace(
            "[interaction]\n",
            "[interaction]\nhandoff_acknowledgement_topics=[7]\n"
            "telegram_projection=true\ntelegram_entry_projection=true\n", 1)
        if not telegram:
            config = config.replace("[telegram]\n", "[telegram]\nenabled=false\n", 1)
        if harness == "codex":
            journey.exposures = log
            cwd, = journey.row("SELECT cwd FROM sessions WHERE thread_id=7")[0]
            (Path(cwd) / "acknowledgement.txt").write_text("Checkout fixture.")
            config += journey.target_config
        else:
            store = f'goose_topic_store_id="{uuid.uuid4()}"\n' if harness == "goose" else ""
            args = [sys.executable, str(worker), str(log), "automatic" if automatic else "question"]
            config += journey.target_config.replace('name="Alpha"', f'name="Alpha"\nharness="{harness}"')
            config += f"""
[interaction.{harness}_foreground]
{store}worker_command={json.dumps(args)}
interaction_direct=true
[interaction.{harness}_foreground.transport]
command={json.dumps([sys.executable, str(host)])}
source={{kind="body",being_ref="{BEING}",embodiment_id="{BODY}"}}
timeout_seconds=5
"""
        journey.config.write_text(config)
        journey.routing = True
        journey.allow_local_dependencies = True
        journey.start()
        journey.wait_control_socket(journey.socket)
        binding = journey.read("presentation", "list", "0", "0")["result"]["binding"]
        original = str(uuid.uuid4())
        journey.read("input", "submit-human", json.dumps({"id": original, "binding": binding,
                     "text": "Ask Alpha to review this project."}))
        journey.wait(lambda: journey.row("SELECT phase FROM conversation_inputs WHERE id=?",
                                        (original,)) == [("accepted",)])
        result = journey.call("route-ack-caller", "dispatch", {
            "input_ref": original, "destinations": [{"selector": "Beta", "relation": "new", "requests": []}],
        })
        assert result["results"][0]["new_admission"], result
        journey.wait(lambda: journey.instructions(8) and journey.instructions(8)[0][1] == "accepted")
        beta, = journey.row("SELECT codex_thread_id FROM sessions WHERE thread_id=8")[0]
        caller = next(send for selected, send in journey.clients.values() if selected == beta)

        def call(ident, op, args):
            caller({"id": ident, "method": "item/tool/call", "params": {
                "threadId": beta, "turnId": journey.workers[beta], "callId": ident,
                "tool": "interaction_controller", "arguments": {"operation": op, "arguments": args},
            }})
            journey.wait(lambda: ident in journey.tool_results)
            result = journey.tool_results[ident]
            assert result["success"], result
            return json.loads(result["contentItems"][0]["text"])

        parent, = [item for item in call("route-ack-parent", "coordination_inputs", {})["inputs"]
                   if item["eligible_coordination_parent"]]
        admission = call("route-ack-admit", "session_request", {
            "parent_instruction": parent["instruction"], "request_id": "clarification-fixture",
            "selector": "Alpha", "text": "Review the fixture project.", "report_to_topic": True,
        })
        if harness == "muse":
            assert admission["kind"] == "handoff_acknowledgement_unavailable", admission
            assert admission["admitted"] is False
            assert not journey.instructions(7)
            assert not log.exists()
            print("PASS a topic requiring acknowledgement cannot fall back to unrestricted Muse work.")
            return
        assert admission.get("new_admission"), admission
        instruction = admission["instruction"]["id"]
        if not automatic:
            journey.wait(lambda: journey.row("SELECT phase FROM interaction_handoff_acknowledgements "
                                        "WHERE instruction=?", (instruction,)) == [("answered",)])
            assert journey.row("SELECT phase FROM interaction_instructions WHERE id=?", (instruction,)) == [
                ("retained_unsent",)]
            assert len(log.read_text().splitlines()) == 1
        if automatic:
            if telegram:
                message = "I can review the project."
                journey.wait(lambda: journey.has(message, 7) and journey.has(message, 8))
        elif telegram:
            journey.wait(lambda: journey.has(QUESTION, 7) and journey.has(QUESTION, 8))
            reply = next(message["message_id"] for message, _ in journey.messages
                         if message.get("message_thread_id") == 7 and QUESTION in message["text"])
            journey.admit(CLARIFICATION, topic=7, reply=reply)
        else:
            import sqlite3
            from dashboard.session_view import read_handoff_acknowledgements

            journey.stop()
            journey.start()
            journey.wait_control_socket(journey.socket)
            assert len(log.read_text().splitlines()) == 1
            session, = journey.row("SELECT id FROM sessions WHERE thread_id=7")[0]
            with sqlite3.connect(journey.root / "state.sqlite") as db:
                prompt, = read_handoff_acknowledgements(db, session, 100)
            answer = json.dumps({"id": str(uuid.uuid4()), "binding": binding,
                                 "text": CLARIFICATION, "reply": prompt["reply"]})
            journey.read("input", "submit-human", answer)
            journey.read("input", "submit-human", answer)
        journey.wait(lambda: log.is_file() and len(log.read_text().splitlines()) == 2)
        prepare, work = map(json.loads, log.read_text().splitlines())
        assert prepare["ack"] and not work["ack"] and prepare["native"] == work["native"]
        assert prepare["input"] != work["input"] == instruction
        journey.wait(lambda: journey.row("SELECT phase FROM interaction_instructions WHERE id=?",
                                        (instruction,)) == [("accepted",)])
        journey.wait(lambda: journey.row(
            """SELECT count(*) FROM interaction_results r
               JOIN turns t ON t.id=r.local_turn
               JOIN interaction_instructions i ON json_extract(i.doc,'$.local_turn')=t.id
               WHERE i.id=? AND t.status='completed' AND r.body LIKE 'Synthetic work finished.%'""",
            (instruction,),) == [(1,)])
        assert journey.row("SELECT count(*) FROM interaction_handoff_clarifications WHERE instruction=?",
                           (instruction,)) == [(0 if automatic else 1,)]
        assert len(log.read_text().splitlines()) == 2
        print(f"PASS {harness.capitalize()} on {('Telegram' if telegram else 'DaimonApp without Telegram')}: "
              + ("no question needed, original ran once on the same native session." if automatic else
                 "paired reply settled the exact question, original ran once on the same native session."))
    finally:
        journey.close()


if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    binary = str(Path(sys.argv[1]).resolve())
    for harness in ("claude", "codex", "goose", "qwen"):
        for telegram in (False, True):
            run(binary, telegram=telegram, harness=harness)
    for telegram in (False, True):
        run(binary, telegram=telegram, harness="qwen", automatic=True)
    run(binary, telegram=False, harness="muse")
