#!/usr/bin/env python3
"""Zero-quota deploy canary worker (portable worker protocol, ACP-style slot).

An owner configures it as the worker of one dedicated canary target (for
example the minimax_foreground slot on a host that does not use MiniMax) so
daimon-deploy can verify one original and its visible reply after a selection
without any model call. It answers each original with an echo of its canary
nonce. It reads nothing else, writes nothing and opens no network connection.
Standard library only.
"""
import json
import re
import sys

NONCE = re.compile(r"canary-[0-9a-f]{32}")


def main():
    if "--observe-models" in sys.argv or "--observe-runtime" in sys.argv:
        print("[]" if "--observe-models" in sys.argv else "{}")
        return 0
    packet = json.loads(sys.stdin.readline())
    ids = {key: packet[key] for key in ("schema", "inputId", "sessionId")}
    native = packet.get("resume") or packet["sessionId"]

    def emit(frame):
        print(json.dumps(dict(ids, **frame)), flush=True)

    emit({"type": "prepare_submission", "nativeSessionId": native, "workspace": packet.get("workspace"),
          "inputAcceptance": True})
    decision = json.loads(sys.stdin.readline())
    if not decision.get("committed"):
        # The protocol closes a declined submission with an outcome frame; an
        # exit without one reads as an unconfirmed worker frame in the Gateway.
        emit({"type": "outcome", "outcome": {"phase": "not_submitted", "reason": "canary_submission_declined"}})
        return 0
    if decision.get("observeAcceptance"):
        emit({"type": "input_accepted", "nativeSessionId": native})
    found = NONCE.search(packet.get("text") or "")
    reply = f"Canary reply {found.group(0)}" if found else "Canary reply (no nonce in the original)"
    emit({"type": "outcome", "outcome": {"phase": "completed", "sessionId": native, "text": reply}})
    return 0


if __name__ == "__main__":
    sys.exit(main())
