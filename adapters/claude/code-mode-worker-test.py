#!/usr/bin/env python3
"""Correlate an isolated PTY fixture with the Gateway worker wire protocol."""
import json
from pathlib import Path
import select
import subprocess
from tempfile import TemporaryDirectory
import unittest
from uuid import uuid4


WORKER = Path(__file__).with_name("code-mode-worker.py")
SCHEMA = "daimon-gateway.claude-turn/v2"
FIXTURE = r'''
import json, os, re, sys, tty
from pathlib import Path
from uuid import uuid4

if sys.argv[1:3] == ["auth", "status"]:
    print(json.dumps(dict(loggedIn=True, authMethod="claude.ai", apiProvider="firstParty",
                          email="fixture@example.invalid")))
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
keys = dict(sessionId=native, cwd=workspace, isSidechain=False)
root, answer, decoy = [str(uuid4()) for _ in range(3)]
rows = [
    dict(**keys, uuid=root, type="user", message={"role":"user","content":original}),
    dict(**keys, uuid=decoy, type="assistant", parentUuid=None, requestId="decoy",
         message={"stop_reason":"end_turn","content":[{"type":"text","text":"WRONG"}]}),
    dict(**keys, uuid=answer, type="assistant", parentUuid=root, requestId="fixture",
         message={"stop_reason":"end_turn","usage":{"input_tokens":2,"output_tokens":4},
                  "content":[{"type":"text","text":"Receipt verified"}]}),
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
            prior = None
            native = None
            for allowed in (True, False, True):
                with subprocess.Popen(["/usr/bin/python3", "-B", str(WORKER), "--profile", str(profile)],
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0) as child:
                    coordinates = dict(schema=SCHEMA, inputId=str(uuid4()), sessionId=str(uuid4()))
                    send(child, dict(**coordinates, type="start", freshNativeSessionId=str(uuid4()),
                                     text="Fixture only\nSecond line", humanOriginal=True,
                                     body=body, workspace=root, topicId="17", resume=prior))
                    prepare = read(child)
                    self.assertEqual(prepare["type"], "prepare_submission")
                    self.assertIs(prepare["workAcceptance"], True)
                    native = native or prepare["nativeSessionId"]
                    self.assertEqual(prepare["nativeSessionId"], native)
                    send(child, dict(**coordinates, type="submission_decision", committed=allowed,
                                     observeAcceptance=True, requireWork=True))
                    if allowed:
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


if __name__ == "__main__":
    unittest.main()
