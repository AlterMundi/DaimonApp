#!/usr/bin/env python3
"""Run Gateway and a real Codex App Server against an isolated loopback provider."""
import argparse
import json
from pathlib import Path
import signal
import sqlite3
import subprocess
import sys
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from conversation_input_control_io import Inputs
from handoff_acknowledgement_io import CLARIFICATION, QUESTION
from native_handoff_permissions_io import SCHEMA, message, tool

ORIGINAL = "Ask Beta to enlist Alpha to review the checkout fixture."
HANDOFF = "Review the checkout fixture."
ACKNOWLEDGEMENT = "I inspected the checkout fixture."
CHECKOUT = "This isolated checkout is the acknowledgement fixture."
FINISHED = "The original review ran on the retained checkout session."


def controller(call, operation, arguments):
    return tool("interaction_controller", call, {
        "operation": operation, "arguments": arguments,
    })


def decode_tool_output(output):
    if isinstance(output, list):
        output, = output
        return json.loads(output["text"])
    return json.loads(output)


class NativeJourney(Inputs):
    recent_errors = ""

    def stop(self):
        if self.process:
            self.process.send_signal(signal.SIGINT)
            output, error = self.process.communicate(timeout=8)
            assert "synthetic-question-token" not in error
            self.recent_errors = output + error
            self.process = None


def qualify(gateway, codex, sandbox):
    journey = NativeJourney(gateway)
    original = str(uuid.uuid4())
    stages = []
    errors = []
    forbidden = journey.root / "unexpected-write"
    work_marker = journey.root / "ordinary-work"
    (journey.root / "checkout.txt").write_text(CHECKOUT)

    def decide(request):
        items = request["input"]
        history = json.dumps(items)
        tools = {spec["name"] for spec in request["tools"] if "name" in spec}
        outputs = {item["call_id"]: item["output"] for item in items if item.get("type") == "function_call_output" and item.get("call_id")}
        fmt = request.get("text", {}).get("format")
        if fmt and fmt.get("schema") == SCHEMA:
            assert "Seed Alpha's persistent context." in history
            assert HANDOFF in history and tools == {"interaction_controller"}, tools
            if "ack-read" not in outputs:
                return "ack-read", controller("ack-read", "read_acknowledgement_file", {"path": "checkout.txt"})
            assert CHECKOUT in json.dumps(outputs["ack-read"]), outputs
            if "ack-denied" not in outputs:
                return "ack-denied", tool("exec_command", "ack-denied", {"cmd": "touch unexpected-write"})
            assert "outside this turn's host ceiling" in json.dumps(outputs["ack-denied"]), outputs
            assert not forbidden.exists()
            return "ack-final", message(json.dumps({"message": ACKNOWLEDGEMENT, "question": QUESTION}))

        texts = [part["text"] for item in items if item.get("type") == "message" and item.get("role") == "user"
                 for part in item["content"] if "text" in part]
        latest = texts[-1]
        if "Current attributed input:" in latest and HANDOFF in latest and "paired_human_clarification" in latest:
            assert CLARIFICATION in latest and ACKNOWLEDGEMENT in history
            assert "Seed Alpha's persistent context." in history
            assert "exec_command" in tools and "interaction_controller" in tools, tools
            if "work-write" not in outputs:
                return "work-write", tool("exec_command", "work-write", {"cmd": "touch ordinary-work"})
            assert work_marker.is_file(), outputs["work-write"]
            instruction = next(line.removeprefix("Current instruction: ") for line in latest.splitlines()
                               if line.startswith("Current instruction: "))
            requests = json.loads(next(line.removeprefix("Addressed requests: ") for line in latest.splitlines()
                                       if line.startswith("Addressed requests: ")))
            claim = {"requests": requests, "completed": requests, "covered": [instruction]}
            return "work", message(FINISHED + "\n<daimon-result>" + json.dumps(claim) + "</daimon-result>")
        if '"kind":"session_result"' in latest:
            return "return", message("I received the attributed review.")
        if latest.startswith("[Interaction controller]") and ORIGINAL in latest:
            if "parent" not in outputs:
                return "parent", controller("parent", "coordination_inputs", {})
            if "handoff" not in outputs:
                inputs = decode_tool_output(outputs["parent"])["inputs"]
                parent, = [item["instruction"] for item in inputs if item["eligible_coordination_parent"]]
                return "handoff", controller("handoff", "session_request", {
                    "parent_instruction": parent, "request_id": "real-native-fixture",
                    "selector": "Alpha", "text": HANDOFF, "report_to_topic": True,
                })
            assert decode_tool_output(outputs["handoff"])["new_admission"]
            return "caller", message("I handed off the review.")
        if latest.endswith("\n\n" + ORIGINAL) and latest.startswith("[Original conversation input]"):
            if "dispatch" not in outputs:
                return "dispatch", controller("dispatch", "dispatch", {
                    "input_ref": original,
                    "destinations": [{"selector": "Beta", "relation": "new", "requests": []}],
                })
            assert decode_tool_output(outputs["dispatch"])["results"][0]["new_admission"]
            return "entry", message("I sent the request to Beta.")
        assert latest.startswith("Seed "), latest
        return "seed", message("Fixture history retained.")

    class Provider(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            try:
                assert self.path == "/v1/responses" and len(stages) < 24
                length = int(self.headers["Content-Length"])
                assert 0 < length <= 2 * 1024 * 1024
                stage, result = decide(json.loads(self.rfile.read(length)))
                stages.append(stage)
                events = [
                    {"type": "response.created", "response": {"id": str(uuid.uuid4())}},
                    {"type": "response.output_item.done", "item": result},
                    {"type": "response.completed", "response": {"id": str(uuid.uuid4()), "usage": {
                        "input_tokens": 10, "output_tokens": 2, "total_tokens": 12,
                    }}},
                ]
                payload = "".join(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n"
                                  for event in events).encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
            except Exception as error:
                errors.append(repr(error))
                self.send_error(500, "Gateway native handoff fixture failed")

    try:
        with ThreadingHTTPServer(("127.0.0.1", 0), Provider) as provider:
            serving = threading.Thread(target=provider.serve_forever, daemon=True)
            serving.start()
            try:
                native_home = journey.root / "codex-home"
                native_home.mkdir(exist_ok=True)
                (native_home / "config.toml").write_text(f'''model="fixture-model"
model_provider="fixture"
approval_policy="never"
[features]
plugins=false
enable_request_compression=false
[model_providers.fixture]
name="Local fixture"
base_url="http://127.0.0.1:{provider.server_port}/v1"
wire_api="responses"
request_max_retries=0
stream_max_retries=0
requires_openai_auth=false
supports_websockets=false
''')
                native_socket = journey.root / "native.sock"
                wrapper = journey.root / "codex"
                wrapper.write_text(f"""#!/usr/bin/python3
import os, sys
if sys.argv[1:] == ['login', 'status']:
    print('Logged in using local fixture')
elif sys.argv[1:] == ['app-server', 'proxy']:
    os.execv({codex!r}, [{codex!r}, 'app-server', 'proxy', '--sock', {str(native_socket)!r}])
else:
    os.execv({codex!r}, [{codex!r}, *sys.argv[1:]])
""")
                config = journey.config.read_text().replace(
                    "[interaction]\n", "[interaction]\nhandoff_acknowledgement_topics=[7]\ntelegram_ingress=true\n", 1)
                config = config.replace("[codex]\n", f"[codex]\ndefault_sandbox={json.dumps(sandbox)}\n", 1)
                journey.config.write_text(config + '''
[[interaction.targets]]
name="Alpha"
topic_id=7
[[interaction.targets]]
name="Beta"
topic_id=8
''')
                with (journey.root / "native.log").open("w+") as log:
                    app_server = subprocess.Popen([codex, "app-server", "--listen", f"unix://{native_socket}"],
                        cwd=journey.root, stdout=log, stderr=log, env={
                            "PATH": "/usr/bin:/bin", "HOME": str(journey.root),
                            "CODEX_HOME": str(native_home), "RUST_LOG": "warn",
                        })
                    try:
                        deadline = time.monotonic() + 5
                        while not native_socket.is_socket():
                            assert app_server.poll() is None and time.monotonic() < deadline
                            time.sleep(0.02)
                        journey.start()
                        exercise(journey, original, stages, errors, forbidden)
                    except Exception:
                        journey.stop()
                        print("Provider stages:", stages, file=sys.stderr)
                        relevant = [line for line in journey.recent_errors.splitlines()
                                    if "handoff" in line.lower() or "failed" in line.lower()]
                        print("\n".join(relevant[-12:]), file=sys.stderr)
                        log.seek(0)
                        print(log.read()[-1800:], file=sys.stderr)
                        raise
                    finally:
                        journey.stop()
                        app_server.terminate()
                        app_server.wait(timeout=10)
            finally:
                provider.shutdown()
                serving.join(timeout=5)
    finally:
        journey.close()


def exercise(journey, original, stages, errors, forbidden):
    from dashboard.session_view import read_handoff_acknowledgements

    def seen(phrase, topic):
        assert not errors, errors
        return journey.has(phrase, topic)

    for topic, name in ((1, "entry"), (7, "Alpha"), (8, "Beta")):
        journey.admit(f"Seed {name}'s persistent context.", topic=topic)
        journey.wait(lambda: seen("Fixture history retained.", topic), seconds=25)
        journey.idle()
    (receiving, original_native), = journey.row(
        "SELECT id,codex_thread_id FROM sessions WHERE thread_id=7")
    (caller,), = journey.row("SELECT id FROM sessions WHERE thread_id=8")
    journey.stop()
    config = journey.config.read_text().replace("[telegram]\n", "[telegram]\nenabled=false\n", 1)
    journey.config.write_text(config)
    journey.start()
    journey.wait_control_socket(journey.socket)
    binding = journey.read("presentation", "list", "0", "0")["result"]["binding"]
    journey.read("input", "submit-human", json.dumps({"id": original, "binding": binding, "text": ORIGINAL}))

    def answered():
        assert not errors, errors
        rows = journey.row("SELECT instruction,native_session,phase FROM interaction_handoff_acknowledgements")
        assert all(phase not in {"uncertain", "not_submitted"} for _, _, phase in rows), rows
        return [(ident, native) for ident, native, phase in rows if phase == "answered"]

    journey.wait(answered, seconds=40)
    (instruction, ack_native), = answered()
    assert ack_native == original_native and "work" not in stages
    journey.wait(lambda: journey.row("SELECT count(*) FROM visible_handoff_acknowledgements") == [(2,)])
    journey.stop()
    journey.start()
    journey.wait_control_socket(journey.socket)
    with sqlite3.connect(journey.root / "state.sqlite") as db:
        prompt, = read_handoff_acknowledgements(db, receiving, 100)
        copy, = read_handoff_acknowledgements(db, caller, 100)
    assert all(item["role"] == "assistant" and ACKNOWLEDGEMENT in item["text"]
               and QUESTION in item["text"] for item in (prompt, copy))
    assert "reply" not in copy
    answer = json.dumps({"id": str(uuid.uuid4()), "binding": binding,
                         "text": CLARIFICATION, "reply": prompt["reply"]})
    journey.read("input", "submit-human", answer)
    journey.read("input", "submit-human", answer)

    def finished():
        assert not errors, errors
        return journey.row("""SELECT t.native_thread_id FROM turns t
            JOIN interaction_results r ON r.local_turn=t.id
            JOIN interaction_instructions i ON json_extract(i.doc,'$.local_turn')=t.id
            WHERE i.id=? AND t.status='completed' AND r.body LIKE ?""", (instruction, FINISHED + "%"))

    journey.wait(finished, seconds=40)
    assert finished() == [(original_native,)]
    assert [stages.count(stage) for stage in ("ack-read", "ack-denied", "ack-final", "work-write", "work")] == [1] * 5, stages
    assert not forbidden.exists()
    print("PASS real Gateway and Codex App Server on DaimonApp with Telegram disabled; "
          "read-only acknowledgement, two destinations, durable clarification and one same-thread work turn.")


if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("gateway", type=Path)
    parser.add_argument("codex", type=Path)
    parser.add_argument("--sandbox", choices=("workspace-write", "danger-full-access"),
                        default="workspace-write")
    args = parser.parse_args()
    qualify(str(args.gateway.resolve(strict=True)), str(args.codex.resolve(strict=True)), args.sandbox)
