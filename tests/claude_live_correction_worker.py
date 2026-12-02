"""Feed the negotiated console protocol to Gateway without a model call."""
import json
import sys
import time
import uuid
from pathlib import Path


def receive():
    return json.loads(sys.stdin.readline())


start = receive()
assert start["nativeGoalCommand"] is True
coordinates = {key: start[key] for key in ("schema", "inputId", "sessionId")}
resume = start.get("resume") or {}
native = resume.get("sessionId", start["freshNativeSessionId"])


def send(kind, **payload):
    print(json.dumps({**coordinates, "type": kind, **payload}), flush=True)


send("prepare_submission", nativeSessionId=native, sessionScope=resume.get("scope", "a" * 64),
     inputAcceptance=True, workAcceptance=True, steering=True,
     liveCorrectionReplies=True, workspace=start["workspace"])
decision = receive()
assert decision["type"] == "submission_decision" and decision["committed"]
assert decision["steering"] and decision["liveCorrectionReplies"]
send("steer_ready")
send("input_accepted", nativeSessionId=native)
correction = receive()
assert correction["type"] == "steer" and "synthetic correction" in correction["text"]
correction_id = correction["id"]
send("steer_accepted", ids=[correction_id])
reply = dict(id=correction_id, replyId=str(uuid.uuid4()), text="The synthetic goal is still running.")
send("steer_reply", **reply)
send("steer_reply", **reply)
release = Path(sys.argv[1])
deadline = time.monotonic() + 20
while not release.exists():
    if time.monotonic() > deadline:
        raise TimeoutError("Test did not release the synthetic goal")
    time.sleep(0.05)
send("outcome", outcome={"phase": "completed", "sessionId": native,
                         "text": "The synthetic goal has finished.", "steerSubmitted": [correction_id]})
