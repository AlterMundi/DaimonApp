#!/usr/bin/env python3
"""Zero-quota deploy canary worker (portable worker protocol, ACP-style slot).

An owner configures it as the worker of one dedicated canary target (for
example the minimax_foreground slot on a host that does not use MiniMax) so
daimon-deploy can verify one original and its visible reply after a selection
without any model call. It answers each deploy probe with an exact echo of
its canary nonce. Anything else (a person writing in the canary topic, a goal
round) gets one short explanation in the paired human's language, read from
the release's own Gateway profile (`telegram.human_request_language`, the
same setting Gateway's localized notices use). It reads nothing else, writes
nothing and opens no network connection. Standard library only.
"""
import json
import re
import sys
import tomllib
from pathlib import Path

NONCE = re.compile(r"canary-[0-9a-f]{32}")
# The release directory holds this file at deploy/daimon-deploy/ and its
# rendered Gateway profile at the top.
PROFILE = Path(__file__).resolve().parents[2] / "gateway.toml"
EXPLANATION = {
    "es": "Soy el topic de prueba de los despliegues: acá no converso. Escribime en otro topic.",
    "en": "This is the deploy test topic: I don't chat here. Write to me in another topic.",
}


def human_language(profile=PROFILE):
    """The configured human language, or English when it is unknown."""
    try:
        with open(profile, "rb") as stream:
            language = tomllib.load(stream).get("telegram", {}).get("human_request_language", "en")
    except (OSError, ValueError, AttributeError):
        return "en"
    return language if language in EXPLANATION else "en"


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
    reply = f"Canary reply {found.group(0)}" if found else EXPLANATION[human_language()]
    emit({"type": "outcome", "outcome": {"phase": "completed", "sessionId": native, "text": reply}})
    return 0


if __name__ == "__main__":
    sys.exit(main())
