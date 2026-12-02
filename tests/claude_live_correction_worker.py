"""Feed the negotiated console protocol to Gateway without a model call."""
import json
import sys
import time
import uuid
from pathlib import Path


def receive():
    return json.loads(sys.stdin.readline())


start = receive()
release = Path(sys.argv[1])
goal_return = "caller" in sys.argv[2:] and not start.get("nativeGoalCommand")
forward = "forward" in sys.argv[2:]
assert forward or goal_return or start["nativeGoalCommand"] is True
coordinates = {key: start[key] for key in ("schema", "inputId", "sessionId")}
resume = start.get("resume") or {}
native = resume.get("sessionId", start["freshNativeSessionId"])


def send(kind, **payload):
    print(json.dumps({**coordinates, "type": kind, **payload}), flush=True)


if forward:
    assert not start.get("nativeGoalCommand") and start.get("controller") is True
    assert start["humanOriginal"] is False
    boundary, quoted = start["text"].split("\n", 1)
    assert "quoted data" in boundary
    payload = json.loads(quoted)
    origin = payload["origin"]
    if origin["type"] == "legacy_recovered":
        assert origin["author"] == "unverified"
        assert payload["content"] == "Earlier retained forward."
        assert resume["sessionId"] == native
    else:
        assert origin == {"type": "hidden_user", "date": 1, "sender_user_name": "Fixture Original Author"}
    if start.get("attachments"):
        assert payload["content"] == "Forwarded PDF caption."
        [file] = start["attachments"]
        assert file["name"] == "forward-fixture.pdf" and file["mime"] == "application/pdf"
        assert Path(file["path"]).read_bytes() == b"%PDF-1.4\nforwarded document fixture\n%%EOF"
    elif origin["type"] != "legacy_recovered":
        assert payload["content"] == "/goal clear"
    send("prepare_submission", nativeSessionId=native, sessionScope=resume.get("scope", "a" * 64),
         inputAcceptance=True, workAcceptance=True, workspace=start["workspace"])
    decision = receive()
    assert decision["committed"] and decision["observeAcceptance"]
    send("input_accepted", nativeSessionId=native)
    send("controller_call", nativeSessionId=native, callId=1, operation="capabilities", arguments={})
    refused = receive()
    assert refused["type"] == "controller_reply" and refused["success"] is False
    assert "no controller authority" in refused["text"]
    send("outcome", outcome={"phase": "completed", "sessionId": native,
                             "text": "The original author's text arrived as context."})
    sys.exit(0)


send("prepare_submission", nativeSessionId=native, sessionScope=resume.get("scope", "a" * 64),
     inputAcceptance=True, workAcceptance=True, steering=True,
     liveCorrectionReplies=True, workspace=start["workspace"],
     **({"liveGoalClear": True} if "clear" in sys.argv[2:] else {}))
decision = receive()
assert decision["type"] == "submission_decision" and decision["committed"]
assert decision["steering"] and decision["liveCorrectionReplies"]
send("steer_ready")
if decision.get("observeAcceptance"):
    send("input_accepted", nativeSessionId=native)
if goal_return:
    assert "Gateway verified the exact native goal control receipt." in start["text"]
    assert "Goal paused." in start["text"]
    send("outcome", outcome={"phase": "completed", "sessionId": native, "text": "Receipt incorporated."})
    sys.exit(0)
if "caller" in sys.argv[2:]:
    assert start["controller"] is True
    send("controller_call", nativeSessionId=native, callId=1, operation="goal",
         arguments={"action": "pause", "parent_instruction": start["inputId"],
                    "request_id": "pause-my-active-fixture", "report_to_topic": False})
    result = receive()
    assert result["type"] == "controller_reply" and result["success"], result
    admitted = json.loads(result["text"])
    assert admitted["kind"] == "local_session_request" and admitted["new_admission"], admitted
    assert admitted["instruction"]["phase"] == "steering", admitted
if "clear" in sys.argv[2:] and release.exists():
    assert resume["sessionId"] == native
    assert start["text"] == "/goal Finish the isolated fixture after a verified pause."
    send("outcome", outcome={"phase": "completed", "sessionId": native,
                             "text": "The same goal condition was restored."})
    sys.exit(0)
correction = receive()
submitted = []
if "clear" in sys.argv[2:]:
    assert decision["liveGoalClear"] and correction["type"] == "goal_clear"
    assert correction["nativeSessionId"] == native
    assert correction["condition"] == start["text"].removeprefix("/goal ")
    if "restart" in sys.argv[2:]:
        release.with_name("goal-clear-written").touch()
        limit = time.monotonic() + 20
        while not release.with_name("goal-clear-ack").exists():
            if time.monotonic() > limit:
                raise TimeoutError("Test did not release the goal receipt")
            time.sleep(0.05)
    send("goal_control_result", operationId=correction["operationId"],
         phase="applied", nativeReceiptId=str(uuid.uuid4()))
else:
    assert correction["type"] == "steer" and "synthetic correction" in correction["text"]
    correction_id = correction["id"]
    submitted.append(correction_id)
    send("steer_accepted", ids=[correction_id])
    reply = dict(id=correction_id, replyId=str(uuid.uuid4()), text="The synthetic goal is still running.")
    send("steer_reply", **reply)
    send("steer_reply", **reply)
deadline = time.monotonic() + 20
while not release.exists():
    if time.monotonic() > deadline:
        raise TimeoutError("Test did not release the synthetic goal")
    time.sleep(0.05)
send("outcome", outcome={"phase": "completed", "sessionId": native,
                         "text": "The synthetic goal has finished.", "steerSubmitted": submitted})
