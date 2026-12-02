#!/usr/bin/env python3
"""Correlate an isolated PTY fixture with the Gateway worker wire protocol."""
import fcntl
import importlib.util
import json
from pathlib import Path
import re
import select
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
import time
from uuid import uuid4


WORKER = Path(__file__).with_name("code-mode-worker.py")
CONSOLE = Path(__file__).with_name("console-worker.py")
SCHEMA = "daimon-gateway.claude-turn/v2"
FIXTURE = r'''
import json, os, re, subprocess, sys, tty
from pathlib import Path
from uuid import uuid4

if sys.argv[1:3] == ["auth", "status"]:
    print(json.dumps(dict(loggedIn=True, authMethod="claude.ai", apiProvider="firstParty",
                          email="fixture@example.invalid")))
    raise SystemExit
if "--print" in sys.argv:
    assert os.environ["CLAUDE_CODE_EXPERIMENTAL_CODE_MODE"] == "0"
    assert not any(flag in sys.argv for flag in ("--mcp-config", "--dangerously-skip-permissions"))
    assert "--disable-slash-commands" in sys.argv and "--no-chrome" in sys.argv
    assert sys.argv[sys.argv.index("--tools") + 1] == "Read,Glob,Grep"
    assert json.loads(sys.argv[sys.argv.index("--settings") + 1])["disableAllHooks"]
    flag = "--resume" if "--resume" in sys.argv else "--session-id"
    native = sys.argv[sys.argv.index(flag) + 1]
    text = sys.stdin.read()
    assert "[attributed session context]" in text and "Fixture only" in text
    workspace = os.getcwd()
    project = re.sub(r"[^A-Za-z0-9-]", "-", workspace)
    path = Path.home() / ".claude" / "projects" / project / (native + ".jsonl")
    assert path.exists() == (flag == "--resume")
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a") as out:
        out.write(json.dumps(dict(sessionId=native, cwd=workspace, type="user",
                                  message={"role":"user","content":text})) + "\n")
    print(json.dumps(dict(type="result", subtype="success", is_error=False, session_id=native,
                          structured_output=dict(message="I can inspect the fixture.", question=None),
                          usage={"input_tokens":2, "output_tokens":3})))
    raise SystemExit
native = sys.argv[2]
workspace = os.getcwd()
project = re.sub(r"[^A-Za-z0-9-]", "-", workspace)
path = Path.home() / ".claude" / "projects" / project / (native + ".jsonl")
tty.setraw(0)
os.write(1, b"Code Mode (experimental) is on\r\ndon\'t ask on\r\n")
received = b""
while not received.endswith(b"\r"):
    received += os.read(0, 4096)
assert received.startswith(b"\x1b[200~") and received.endswith(b"\x1b[201~\r")
original = received[6:-7].decode()
if "interrupt-before-result" in original:
    (Path(workspace) / "synthetic-submitted").touch()
    assert os.read(0, 1) == b"\x1b"
    (Path(workspace) / "synthetic-interrupt").touch()
    raise SystemExit
answer_text = "Receipt verified"
if "--mcp-config" in sys.argv:
    config = json.loads(Path(sys.argv[sys.argv.index("--mcp-config") + 1]).read_text())["mcpServers"]
    gateway = config["gateway"]
    assert "fixture-file" in original and "fixture-startup-context" in original
    assert "fixture-standing-identity" in sys.argv
    endpoint = [gateway["command"], *gateway["args"]]
    commands = [{"jsonrpc": "2.0", "id": 1, "method": "initialize"},
                {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
                {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                 "params": {"name": "interaction_controller",
                            "arguments": {"operation": "capabilities", "arguments": {}}}}]
    raw = "".join(json.dumps(x) + "\n" for x in commands)
    results = subprocess.check_output(endpoint, input=raw, text=True, timeout=8)
    init, listing, reply = map(json.loads, results.splitlines())
    assert init["result"]["capabilities"] == {"tools": {}}
    assert listing["result"]["tools"][0]["name"] == "interaction_controller"
    answer_text = reply["result"]["content"][0]["text"]
    assert not reply["result"]["isError"]
keys = dict(sessionId=native, cwd=workspace, isSidechain=False)
root, answer, decoy = [str(uuid4()) for _ in range(3)]
rows = [
    dict(**keys, uuid=root, type="user", message={"role":"user","content":original}),
    dict(**keys, uuid=decoy, type="assistant", parentUuid=None, requestId="decoy",
         message={"stop_reason":"end_turn","content":[{"type":"text","text":"WRONG"}]}),
    dict(**keys, uuid=answer, type="assistant", parentUuid=root, requestId="fixture",
         message={"stop_reason":"end_turn","usage":{"input_tokens":2,"output_tokens":4},
                  "content":[{"type":"text","text":answer_text}]}),
]
path.parent.mkdir(parents=True, exist_ok=True)
with path.open("a") as out:
    out.write("".join(json.dumps(row) + "\n" for row in rows))
while True:
    os.read(0, 4096)
'''


def read(child):
    if not select.select([child.stdout], [], [], 8)[0]:
        raise AssertionError("Worker did not produce a frame")
    return json.loads(child.stdout.readline())


def send(child, value):
    child.stdin.write((json.dumps(value) + "\n").encode())
    child.stdin.flush()


class Worker(unittest.TestCase):
    def test_console_confirms_code_mode_only_when_selected(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        console = module.Console.__new__(module.Console)
        dialog = "Code Mode (experimental)\n❯ No, start without it\n  Yes, turn on Code Mode\n"
        with (
            patch.object(console, "screen", return_value=dialog),
            patch.object(console, "key") as key,
        ):
            with self.assertRaisesRegex(ValueError, "Unexpected Code Mode"):
                console.ready()
            key.assert_not_called()
        with (
            patch.object(console, "screen", side_effect=[
                dialog.replace("❯", ""), dialog, dialog.replace("❯", ""), "❯\nshift+tab",
            ]),
            patch.object(console, "key") as key,
            patch.object(module.time, "sleep"),
        ):
            self.assertTrue(console.ready(code_mode=True))
            self.assertEqual([call.args for call in key.call_args_list], [("Down",), ("Enter",)])

    def test_console_retained_terminal_matches_exact_original_and_stop_chain(self):
        spec = importlib.util.spec_from_file_location("console", CONSOLE)
        console = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(console)
        with TemporaryDirectory(prefix="claude-console-receipt-") as root:
            path = Path(root) / "native.jsonl"
            native, original, first, answer, summary, terminal = [str(uuid4()) for _ in range(6)]
            rows = [
                dict(type="user", uuid=first, message={"content": f"[Gateway original {original}]\nWork."}),
                dict(type="assistant", uuid=answer, parentUuid=first,
                     message={"content": "Native reply", "stop_reason": "end_turn"}),
                dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=answer,
                     preventedContinuation=False),
                dict(type="system", subtype="turn_duration", uuid=terminal, parentUuid=summary),
            ]

            def write(entries):
                path.write_text("".join(json.dumps(dict(sessionId=native, **row)) + "\n" for row in entries))

            write(rows)
            result = console.retained_terminal_receipt(path, native, original)
            self.assertEqual(result, dict(inputId=original, sessionId=native, rootId=first,
                                          answerId=answer, terminalId=terminal, text="Native reply"))
            with self.assertRaises(ValueError):
                console.retained_terminal_receipt(path, native, str(uuid4()))
            write([*rows[:2], dict(rows[2], preventedContinuation=True), rows[3]])
            with self.assertRaises(ValueError):
                console.retained_terminal_receipt(path, native, original)
            write([*rows[:3], dict(rows[3], parentUuid=str(uuid4()))])
            with self.assertRaises(ValueError):
                console.retained_terminal_receipt(path, native, original)
            write([rows[0], dict(type="user", message={"content": "Different input"}), *rows[1:]])
            with self.assertRaises(ValueError):
                console.retained_terminal_receipt(path, native, original)

    def test_console_finishes_from_native_transcript_without_stop_event(self):
        answer = "Texto de prueba." + "🧪ñ" * 12000 + "Fin íntegro."
        harness = r"""import importlib.util, json, sys
from pathlib import Path
from types import SimpleNamespace
from uuid import uuid4

spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
state = Path(sys.argv[2])
native = sys.argv[3]
transcript = state / "transcript.jsonl"
worker.cmw.workspace_transcript = lambda *_: transcript
worker.cmw.account_verified = lambda *_: True

def paste(packet):
    root, answer, summary = [str(uuid4()) for _ in range(3)]
    rows = [
        dict(type="user", uuid=root, message={"content": packet}),
        dict(type="assistant", uuid=answer, parentUuid=root,
             message={"content": sys.argv[4], "stop_reason": "end_turn"}),
        dict(type="system", subtype="stop_hook_summary", uuid=summary, parentUuid=answer,
             preventedContinuation=False),
        dict(type="system", subtype="turn_duration", parentUuid=summary),
    ]
    transcript.write_text("".join(json.dumps(dict(sessionId=native, **row)) + "\n" for row in rows))

console = SimpleNamespace(state=state, running_session=lambda: native, screen=lambda: "",
                          paste=paste, owned_server=lambda: True, server_alive=lambda: True)
start = worker.cmw.frame(3)
coordinates = {key: start[key] for key in ("schema", "inputId", "sessionId")}
def outcome(value):
    worker.cmw.send(coordinates, "outcome", outcome=value)
worker.run_turn({"workspace": str(state)}, "fixture-scope", "", {}, start, coordinates, outcome,
                console)
"""
        with TemporaryDirectory(prefix="claude-console-terminal-") as root:
            native = str(uuid4())
            coords = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
            child = subprocess.Popen(
                ["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE), root, native, answer],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0,
            )
            with child:
                try:
                    send(child, dict(**coords, type="start", freshNativeSessionId=native,
                                     text="Fixture original", humanOriginal=True))
                    self.assertEqual(read(child)["type"], "prepare_submission")
                    send(child, dict(**coords, type="submission_decision", committed=True,
                                     observeAcceptance=True))
                    self.assertEqual(read(child)["type"], "input_accepted")
                    result = read(child)["outcome"]
                    self.assertEqual(result["phase"], "completed")
                    self.assertEqual(result["sessionId"], native)
                    self.assertEqual(result["completeText"], answer)
                    self.assertLessEqual(len(result["text"].encode()), 65000)
                    self.assertEqual(result["steerSubmitted"], [])
                    self.assertEqual(child.wait(timeout=4), 0)
                finally:
                    if child.poll() is None:
                        child.kill()

    def test_acknowledgement_requires_exact_permission_and_work_resumes(self):
        with TemporaryDirectory(prefix="code-mode-handoff-fixture-") as root:
            base = Path(root)
            shim = base / "fake-claude"
            shim.write_text("#!/usr/bin/python3\n" + FIXTURE)
            shim.chmod(0o700)
            body = {"beingRef": "fixture", "embodimentId": "fixture-body",
                    "incarnationId": "fixture-incarnation", "manifestHash": "0" * 64}
            profile = base / "profile.json"
            profile.write_text(json.dumps({"binary": str(shim), "home": root, "workspace": root,
                "topicId": "17", "model": "fixture", "subscriptionEmail": "fixture@example.invalid", "body": body}))
            profile.chmod(0o600)

            def invoke(resume=None, *, acknowledgement=False, attestation=False):
                with subprocess.Popen(["/usr/bin/python3", "-B", str(WORKER), "--profile", str(profile),
                                       "--topic-models-v1", "--session-selection-v1"],
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0) as child:
                    coordinates = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                    packet = dict(**coordinates, type="start", freshNativeSessionId=str(uuid4()),
                                  text="Fixture only", humanOriginal=False, routedHuman=True,
                                  routedHostAccess=True, body=body, workspace=root, topicId="17", resume=resume)
                    if acknowledgement:
                        packet["handoffAcknowledgement"] = True
                    send(child, packet)
                    prepared = read(child)
                    self.assertEqual(prepared["type"], "prepare_submission")
                    self.assertIs(prepared.get("handoffAcknowledgement", False), acknowledgement)
                    decision = dict(**coordinates, type="submission_decision", committed=True)
                    if attestation:
                        decision["handoffAcknowledgement"] = True
                    send(child, decision)
                    result = read(child)["outcome"]
                    self.assertEqual(child.wait(timeout=4), 0)
                    return prepared, result

            _, refused = invoke(acknowledgement=True)
            self.assertEqual(refused["phase"], "not_submitted")
            self.assertFalse((base / ".claude" / "projects").exists())
            prepared, acknowledged = invoke(acknowledgement=True, attestation=True)
            self.assertEqual(acknowledged["handoffAcknowledgement"], {"question": None})
            self.assertEqual(acknowledged["tokens"], {"input_tokens": 2, "output_tokens": 3})
            native = prepared["nativeSessionId"]
            self.assertEqual(acknowledged["sessionId"], native)
            _, finished = invoke(resume={"sessionId": native, "scope": prepared["sessionScope"]})
            self.assertEqual(finished["sessionId"], native)
            self.assertEqual(finished["text"], "Receipt verified")

    def test_console_acknowledges_only_without_a_resident_writer(self):
        with TemporaryDirectory(prefix="claude-console-handoff-") as root:
            base = Path(root)
            shim = base / "fake-claude"
            shim.write_text("#!/usr/bin/python3\n" + FIXTURE)
            shim.chmod(0o700)
            body = {"beingRef": "fixture", "embodimentId": "fixture-body",
                    "incarnationId": "fixture-incarnation", "manifestHash": "0" * 64}
            profile = base / "profile.json"
            profile.write_text(json.dumps({"binary": str(shim), "home": root, "workspace": root,
                "topicId": "17", "model": "fixture", "subscriptionEmail": "fixture@example.invalid", "body": body}))
            profile.chmod(0o600)
            harness = r"""import importlib.util, sys
from pathlib import Path
from types import SimpleNamespace
spec = importlib.util.spec_from_file_location("console", sys.argv[1])
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
worker.STATE_ROOT = Path(sys.argv[2])
status = sys.argv[4]
worker.Console.unit_status = lambda self: SimpleNamespace(
    stdout=status + "\n", returncode={"inactive": 4, "active": 0, "unknown": 1}[status])
worker.Console.server_alive = lambda self: status == "active"
worker.main(sys.argv[3])
"""
            native = str(uuid4())
            state = base / "17"
            state.mkdir()
            project = re.sub(r"[^A-Za-z0-9-]", "-", str(base))
            transcript = base / ".claude" / "projects" / project / (native + ".jsonl")

            def invoke(status, resume=None, permit=True):
                with subprocess.Popen(["/usr/bin/python3", "-B", "-c", harness, str(CONSOLE),
                                       root, str(profile), status], stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, bufsize=0) as child:
                    coordinates = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                    packet = dict(**coordinates, type="start", freshNativeSessionId=native,
                                  text="Fixture only", humanOriginal=False, routedHuman=True,
                                  routedHostAccess=True, body=body, workspace=root, topicId="17",
                                  resume=resume, handoffAcknowledgement=True)
                    send(child, packet)
                    result = read(child)
                    if result["type"] == "prepare_submission":
                        selected = result
                        self.assertIs(selected["handoffAcknowledgement"], True)
                        self.assertEqual(selected["nativeSessionId"], native)
                        send(child, dict(**coordinates, type="submission_decision", committed=True,
                                         handoffAcknowledgement=permit))
                        result = read(child)
                    else:
                        selected = None
                    self.assertEqual(child.wait(timeout=4), 0)
                    return selected, result["outcome"]

            for status in ("active", "unknown"):
                selected, refused = invoke(status)
                self.assertIsNone(selected)
                self.assertEqual(refused["phase"], "not_submitted")
            with (state / "writer.lock").open("a") as lease:
                fcntl.flock(lease, fcntl.LOCK_EX)
                selected, refused = invoke("inactive")
                self.assertIsNone(selected)
                self.assertEqual(refused["reason"], "console_writer_busy")
            (state / "turn-active").write_text("unresolved prior writer")
            selected, refused = invoke("inactive")
            self.assertIsNone(selected)
            self.assertEqual(refused["reason"], "console_acknowledgement_resident_writer_present")
            (state / "turn-active").unlink()
            _, refused = invoke("inactive", permit=False)
            self.assertEqual(refused["phase"], "not_submitted")
            self.assertFalse(transcript.is_file())

            prepared, outcome = invoke("inactive")
            self.assertEqual(outcome["sessionId"], native)
            self.assertEqual(outcome["handoffAcknowledgement"], {"question": None})
            self.assertTrue(transcript.is_file())
            before = transcript.read_bytes()
            pin = {"sessionId": native, "scope": prepared["sessionScope"]}
            _, refused = invoke("active", resume=pin)
            self.assertEqual(refused["phase"], "not_submitted")
            self.assertEqual(transcript.read_bytes(), before)
            continued, outcome = invoke("inactive", resume=pin)
            self.assertEqual(continued["sessionScope"], pin["scope"])
            self.assertEqual(outcome["sessionId"], native)
            self.assertEqual(len(transcript.read_bytes().splitlines()), 2)

    def test_exact_fresh_resume_and_refusal(self):
        with TemporaryDirectory(prefix="code-mode-pty-fixture-") as root:
            base = Path(root)
            shim = base / "fake-claude"
            shim.write_text("#!/usr/bin/python3\n" + FIXTURE)
            shim.chmod(0o700)
            body = {"beingRef": "fixture", "embodimentId": "fixture-body",
                    "incarnationId": "fixture-incarnation", "manifestHash": "0" * 64}
            profile = base / "profile.json"
            profile.write_text(json.dumps({"binary": str(shim), "home": root, "workspace": root,
                "topicId": "17", "model": "fixture", "subscriptionEmail": "fixture@example.invalid", "body": body}))
            profile.chmod(0o600)
            checked = subprocess.run(["/usr/bin/python3", "-B", str(WORKER), "--check-profile", str(profile)],
                                     timeout=8)
            self.assertEqual(checked.returncode, 0)
            prior = None
            native = None
            for allowed in (True, False, True):
                with subprocess.Popen(["/usr/bin/python3", "-B", str(WORKER), "--profile", str(profile)],
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0) as child:
                    coordinates = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                    send(child, dict(**coordinates, type="start", freshNativeSessionId=str(uuid4()),
                                     text="Fixture only\nSecond line", humanOriginal=True,
                                     body=body, workspace=root, topicId="17", resume=prior,
                                     controller=True, standingIdentity="fixture-standing-identity",
                                     sessionInstructions="fixture-startup-context",
                                     attachments=[{"name": "fixture-file", "mime": "text/plain",
                                                   "path": str(base / "fixture.txt")}]))
                    prepare = read(child)
                    self.assertEqual(prepare["type"], "prepare_submission")
                    self.assertIs(prepare["workAcceptance"], True)
                    native = native or prepare["nativeSessionId"]
                    self.assertEqual(prepare["nativeSessionId"], native)
                    send(child, dict(**coordinates, type="submission_decision", committed=allowed,
                                     observeAcceptance=True, requireWork=True))
                    if allowed:
                        self.assertEqual(read(child), dict(**coordinates, type="controller_call",
                            nativeSessionId=native, callId=1, operation="capabilities", arguments={}))
                        send(child, dict(**coordinates, type="controller_reply", callId=1, success=True,
                                         text="Receipt verified"))
                        self.assertEqual(read(child), dict(**coordinates, type="input_accepted",
                                                          nativeSessionId=native))
                    outcome = read(child)["outcome"]
                    self.assertEqual(outcome["phase"], "completed" if allowed else "not_submitted")
                    if allowed:
                        self.assertEqual(outcome["text"], "Receipt verified")
                        self.assertEqual(outcome["providerRequests"], 1)
                        self.assertEqual(outcome["tokens"]["output_tokens"], 4)
                    self.assertEqual(child.wait(timeout=4), 0)
                    prior = {"sessionId": native, "scope": prepare["sessionScope"]}

            with subprocess.Popen(["/usr/bin/python3", "-B", str(WORKER), "--profile", str(profile)],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0) as child:
                coordinates = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                send(child, dict(**coordinates, type="start", freshNativeSessionId=str(uuid4()),
                                 text="interrupt-before-result", humanOriginal=True,
                                 body=body, workspace=root, topicId="17", resume=prior))
                self.assertTrue(read(child)["targetedInterrupt"])
                send(child, dict(**coordinates, type="submission_decision", committed=True,
                                 targetedInterrupt=True))
                for _ in range(80):
                    if (base / "synthetic-submitted").exists():
                        break
                    time.sleep(.05)
                self.assertTrue((base / "synthetic-submitted").exists())
                send(child, dict(**coordinates, type="interrupt"))
                self.assertEqual(read(child)["outcome"],
                                 {"phase": "interrupted", "sessionId": native, "cancelled": []})
                self.assertTrue((base / "synthetic-interrupt").exists())
                self.assertEqual(child.wait(timeout=4), 0)


if __name__ == "__main__":
    unittest.main()
