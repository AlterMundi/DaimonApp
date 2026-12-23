#!/usr/bin/env python3
"""An exhausted provider never hands a topic to another provider.

Claude with every pool slot limited, Codex at its usage limit and a Muse
topic at its provider quota each keep their own provider: the human hears
once, in plain language, that the provider is out of quota and when it
resets, and the saved original is delivered to that same provider once it
has room. No other provider is called and no provider fallback is recorded
(docs/provider-quota.md). Telegram, the Codex app server and the
Claude/Muse workers are synthetic; zero model calls.
"""
import json
from pathlib import Path
import re
import sys
import threading
import time

import continuity_observation
from conversation_routing_io import CanonicalRouting

BEING = "dm:being:v1:" + "A" * 43
BODY = "embodiment:fixture"
RESET = 25
WORKER = r'''
import json
import pathlib
import sys
import time

log, plan_path = map(pathlib.Path, sys.argv[1:3])
if "--observe-models" in sys.argv:
    print(json.dumps([{"value": "opus", "resolved": "claude-opus-5-5"}]))
    sys.exit(0)
if "--observe-runtime" in sys.argv or "--observe-failover" in sys.argv:
    print("{}")
    sys.exit(0)
raw = sys.stdin.readline()
packet = json.loads(raw)
ids = {key: packet[key] for key in ("schema", "inputId", "sessionId")}
text = packet["text"]
# Gateway puts the client surface line ("From: Telegram") above the human's text.
if text.startswith("From: ") and "\n" in text:
    text = text.split("\n", 1)[1]
plan = json.loads(plan_path.read_text())
key = next((k for k in plan if k in text), text)
attempts = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
attempt = sum(1 for entry in attempts if entry["key"] == key and entry["step"] != "committed")
steps = plan.get(key, ["ok"])
step = steps[min(attempt, len(steps) - 1)]
resume = packet.get("resume")
native = resume["sessionId"] if resume else packet.get("freshNativeSessionId", packet["sessionId"])
seed = (packet.get("continuitySeed") or {}).get("text")
entry = {"input": packet["inputId"], "key": key, "step": step, "native": native,
         "resumed": bool(resume), "seed": seed, "history": packet.get("historySeed") is not None,
         "human": packet.get("humanOriginal"), "routed": packet.get("routedHuman"),
         "access": packet.get("routedHostAccess"), "text": text}
with log.open("a") as output:
    output.write(json.dumps(entry) + "\n")
if step.startswith("limited_after_acceptance"):
    # J12 (core-spec §2.1, review I2): the quota runs out after the original
    # was accepted and work was seen. The attempt is not refused before work.
    # The account this attempt runs under (its session scope) and the spend
    # observed for it are known, so the receipt of this same attempt can be
    # checked: account, session and spend are kept.
    scope = resume["scope"] if resume else "b" * 64
    prepared = dict(ids, type="prepare_submission", nativeSessionId=native,
                    workspace=packet.get("workspace"), sessionScope=scope, inputAcceptance=True)
    print(json.dumps(prepared), flush=True)
    decision = json.loads(sys.stdin.readline())
    assert decision["committed"], decision
    with log.open("a") as output:
        output.write(json.dumps(dict(entry, step="committed", scope=scope)) + "\n")
    if decision.get("observeAcceptance"):
        print(json.dumps(dict(ids, type="input_accepted", nativeSessionId=native)), flush=True)
    _, _, seconds = step.partition(":")
    print(json.dumps(dict(ids, type="outcome", outcome={
        "phase": "subscription_limited", "sessionId": native, "workObserved": True, "terminalObserved": True,
        "sessionUsage": {"resultId": "8f1d2c3b-0000-4000-8000-000000000012",
                         "inputTokens": 1200, "outputTokens": 340,
                         "cacheReadInputTokens": 0, "cacheCreationInputTokens": 0},
        "limit": {"window": "five_hour", "resetsAt": int((time.time() + int(seconds or 30)) * 1000)}})), flush=True)
    sys.exit(0)
if step != "ok":
    reason, _, seconds = step.partition(":")
    outcome = {"phase": "not_submitted", "reason": reason}
    if seconds:
        outcome["nextAccountReset"] = int((time.time() + int(seconds)) * 1000)
    print(json.dumps(dict(ids, type="outcome", outcome=outcome)), flush=True)
    sys.exit(0)
prepared = dict(ids, type="prepare_submission", nativeSessionId=native,
                workspace=packet.get("workspace"), sessionScope="a" * 64, inputAcceptance=True)
print(json.dumps(prepared), flush=True)
decision = json.loads(sys.stdin.readline())
assert decision["committed"], decision
with log.open("a") as output:
    output.write(json.dumps(dict(entry, step="committed")) + "\n")
if decision.get("observeAcceptance"):
    print(json.dumps(dict(ids, type="input_accepted", nativeSessionId=native)), flush=True)
print(json.dumps(dict(ids, type="outcome", outcome={
    "phase": "completed", "sessionId": native, "text": "Reply to: " + key})), flush=True)
'''


class Quota(CanonicalRouting):
    """Codex answers every turn that carries one of the journey's messages."""

    def __init__(self, binary):
        self.keys = []
        self.codex_turns = []
        # Keys whose Codex turn fails at the usage limit before any work,
        # with the rollout limits file that names the reset.
        self.usage_limited = {}
        super().__init__(binary)

    def handle_extra_rpc(self, message, send):
        method = message.get("method")
        params = message.get("params", {})
        if self.routing and method in ("turn/start", "turn/steer"):
            text = "\n".join(part.get("text", "") for part in params.get("input", []))
            key = next((k for k in self.keys if k in text), None)
            if key:
                thread = params["threadId"]
                turn = f"fallback-codex-{len(self.codex_turns) + 1}"
                self.codex_turns.append({"method": method, "key": key, "params": params, "text": text})
                if method == "turn/start":
                    send({"id": message["id"], "result": {"turn": {"id": turn}}})
                    self.broadcast(thread, "turn/started", {"turn": {"id": turn, "status": "inProgress"}})
                else:
                    send({"id": message["id"], "result": {"turnId": turn}})
                if key in self.usage_limited and len([t for t in self.codex_turns if t["key"] == key]) == 1:
                    threading.Thread(target=self.codex_limited, args=(thread, turn, key), daemon=True).start()
                    return True
                threading.Thread(target=self.codex_answer, args=(thread, turn, key, text), daemon=True).start()
                return True
        return super().handle_extra_rpc(message, send)

    def codex_answer(self, thread, turn, key, text):
        time.sleep(0.2)
        reply = "Codex reply to: " + key
        instruction = re.search(r"^Current instruction: (\S+)$", text, re.M)
        requests = re.search(r"^Addressed requests: (\[.*\])$", text, re.M)
        if instruction and requests:
            requested = json.loads(requests.group(1))
            claim = {"requests": requested, "covered": [instruction.group(1)], "completed": requested}
            reply += "\n<daimon-result>" + json.dumps(claim) + "</daimon-result>"
        self.broadcast(thread, "item/completed", {"turnId": turn, "item": {
            "id": turn + "-answer", "type": "agentMessage", "phase": "final_answer", "text": reply}})
        self.broadcast(thread, "turn/completed", {"turn": {"id": turn, "status": "completed"}})

    def codex_limited(self, thread, turn, key):
        """The OpenAI usage limit, before any item of the turn."""
        time.sleep(0.2)
        limits, reset = self.usage_limited[key]
        limits.parent.mkdir(parents=True, exist_ok=True)
        limits.write_text(json.dumps({
            "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "payload": {"type": "token_count", "rate_limits": {
                "primary": {"used_percent": 100.0, "window_minutes": 300, "resets_at": reset},
                "secondary": {"used_percent": 40.0, "window_minutes": 10080, "resets_at": reset + 86400}}}}) + "\n")
        error = {"codexErrorInfo": "usageLimitExceeded", "message": "You've hit your usage limit.",
                 "additionalDetails": None}
        self.broadcast(thread, "error", {"turnId": turn, "error": error, "willRetry": False})
        self.broadcast(thread, "turn/completed", {"turn": {"id": turn, "status": "failed", "error": error}})

    def history(self, entry):
        """The gateway_history fragments of one Codex turn, joined."""
        context = entry["params"].get("additionalContext", {})
        parts = sorted(k for k in context if k.startswith("gateway.history.") and k[16:].isdigit())
        return "".join(context[k]["value"] for k in parts)


def run(binary):
    journey = Quota(binary)
    try:
        journey.start()
        for topic in (1, 7, 8, 9):
            journey.admit("Seed the synthetic topic.", topic=topic)
            journey.wait(lambda: journey.has("Initial goal turn delivered.", topic))
            journey.idle()
        journey.stop()
        root = journey.root
        worker = root / "fallback-worker.py"
        worker.write_text(WORKER)
        claude_log, muse_log = root / "claude.jsonl", root / "muse.jsonl"
        claude_plan, muse_plan = root / "claude-plan.json", root / "muse-plan.json"
        claude_plan.write_text("{}")
        muse_plan.write_text("{}")
        host = root / "fallback-host.py"
        host.write_text("import json,sys\nassert sys.argv[1:] == ['--body-status']\nprint(" +
                        repr(json.dumps({"schema": "dm.runtime.status/v1", "integrity": "ok",
                             "being_ref": BEING, "manifest_hash": "a" * 64,
                             "local_origin": {"embodiment_id": BODY, "incarnation_id": "fixture"}})) + ")\n")

        def foreground(section, log, plan):
            return f"""
[interaction.{section}]
worker_command={json.dumps([sys.executable, str(worker), str(log), str(plan)])}
interaction_direct=true
[interaction.{section}.transport]
command={json.dumps([sys.executable, str(host)])}
source={{kind="body",being_ref="{BEING}",embodiment_id="{BODY}"}}
timeout_seconds=5
"""

        config = journey.config.read_text().replace("[telegram]", '[telegram]\nhuman_request_language="es"', 1)
        # The general's Claude exchanges are echoed in its Telegram topic.
        config = config.replace("\n[interaction]\n", "\n[interaction]\ntelegram_entry_projection=true\n", 1)
        config += journey.target_config.replace('name="Alpha"', 'name="Alpha"\nharness="claude"')
        config += '[[interaction.targets]]\nname="Gamma"\ntopic_id=9\nharness="muse"\n'
        config += "[interaction.original_delivery]\ninterval_seconds=5\n"
        config += foreground("claude_foreground", claude_log, claude_plan)
        config += foreground("muse_foreground", muse_log, muse_plan)
        journey.config.write_text(config)
        journey.routing = True
        journey.start()
        journey.wait_control_socket(journey.socket)

        def entries(log, key):
            if not log.exists():
                return []
            return [e for e in map(json.loads, log.read_text().splitlines()) if e["key"] == key]

        def topic_texts(topic):
            return [m.get("text", "") for m, _ in journey.messages if m.get("message_thread_id") == topic]

        def codex(key):
            return [t for t in journey.codex_turns if t["key"] == key]

        def diagnose():
            print("fallbacks", journey.row("SELECT * FROM provider_fallbacks"))
            print("exhaustion", journey.row("SELECT * FROM provider_exhaustion"))
            print("instructions", journey.row(
                "SELECT i.session_id,i.phase,json_extract(i.doc,'$.target_execution.harness'),"
                "json_extract(i.doc,'$.provider_exhausted'),json_extract(i.doc,'$.provider_fallback') "
                "FROM interaction_instructions i ORDER BY rowid DESC LIMIT 6"))
            print("turns", journey.row("SELECT id,session_id,status,execution_harness,native_thread_id "
                                       "FROM turns ORDER BY id DESC LIMIT 8"))
            print("recovery", journey.row("SELECT key,value FROM bot_state WHERE key LIKE 'original_delivery:%'"))
            for log in (claude_log, muse_log):
                print(log.name, log.read_text() if log.exists() else None)
            print("codex", [(t["method"], t["key"]) for t in journey.codex_turns])
            for topic in (1, 7, 8, 9):
                print("topic", topic, topic_texts(topic))
            import os
            for stream in (journey.process.stdout, journey.process.stderr):
                os.set_blocking(stream.fileno(), False)
                try:
                    print("gateway", os.read(stream.fileno(), 65536).decode(errors="replace")[-6000:])
                except BlockingIOError:
                    pass

        def wait(predicate, seconds=90):
            try:
                journey.wait(predicate, seconds=seconds)
            except AssertionError:
                diagnose()
                raise

        def fallbacks():
            return journey.row("SELECT count(*) FROM provider_fallbacks")[0][0]

        def waiting(topic, provider):
            return [t for t in topic_texts(topic) if t.startswith(f"{provider} agotó su cuota")]

        # Claude: every pool slot is limited. It stays on Claude.
        first = "Claude exhausted: first question."
        journey.keys.append(first)
        claude_plan.write_text(json.dumps({first: [f"claude_account_limited:{RESET}", "ok"]}))
        journey.admit(first, topic=7)
        wait(lambda: waiting(7, "Claude"))
        assert "le llega a Claude" in waiting(7, "Claude")[0], waiting(7, "Claude")
        assert not codex(first), "Codex never receives a Claude topic's original"
        wait(lambda: journey.has("Reply to: " + first, 7), seconds=RESET + 60)
        assert not codex(first) and len(waiting(7, "Claude")) == 1, "the human hears once"
        assert fallbacks() == 0, "no provider fallback is recorded"
        print("PASS Claude limited: the original waited for Claude and was answered there")

        # J12 (core-spec §2.1, review I2): the quota runs out after Claude
        # accepted the original and worked on it. Account, session and spend
        # stay; the attempt goes to reconciliation and the same original never
        # re-enters as a first attempt, on Claude or on any other provider.
        accepted = "Claude exhausted after acceptance: question."
        journey.keys.append(accepted)
        claude_plan.write_text(json.dumps({**json.loads(claude_plan.read_text()),
                                           accepted: [f"limited_after_acceptance:{RESET}", "ok"]}))
        update = journey.admit(accepted, topic=7)
        wait(lambda: [e["step"] for e in entries(claude_log, accepted)] == [f"limited_after_acceptance:{RESET}", "committed"])
        time.sleep(RESET + 15)
        seen = entries(claude_log, accepted)
        try:
            assert sum(e["step"] == "committed" for e in seen) == 1, "never re-enters as a first attempt"
            assert all(not e["resumed"] or e["native"] == seen[0]["native"] for e in seen), "same session"
            assert not codex(accepted), "no other provider"
            assert fallbacks() == 0
            outcome = continuity_observation.telegram_outcome(journey.binary, journey.root / "state.sqlite", update, 7)
            assert outcome in ("uncertain", "settled"), outcome
            # The receipt of this same attempt keeps its account scope, its
            # native session and the spend observed for it.
            committed = next(e for e in seen if e["step"] == "committed")
            attempts = continuity_observation.export(journey.binary, journey.root / "state.sqlite", 7)["contract"]["attempts"]
            receipt, = [a for a in attempts if a["native_session"] == committed["native"]
                        and a["observed_usage"] is not None and a["account_scope"] == committed["scope"]]
            assert receipt["harness"] == "claude", receipt
            assert receipt["observed_usage"] == {"resultId": "8f1d2c3b-0000-4000-8000-000000000012",
                                                 "inputTokens": 1200, "outputTokens": 340,
                                                 "cacheReadInputTokens": 0, "cacheCreationInputTokens": 0}, receipt
            assert receipt["status"] != "completed", receipt
        except AssertionError:
            diagnose()
            raise
        print(f"PASS Claude limited after acceptance: kept on its session, reconciled ({outcome}), never a new first attempt")

        # Codex topic with its current window at 100%: it stays on Codex.
        limited = "Codex window full: question."
        journey.keys.append(limited)
        sessions = root / "codex-home" / "sessions"
        sessions.mkdir(parents=True, exist_ok=True)
        reset = int(time.time()) + RESET
        (sessions / "rollout-limits.jsonl").write_text(json.dumps({
            "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "payload": {"type": "token_count", "rate_limits": {
                "primary": {"used_percent": 100.0, "window_minutes": 300, "resets_at": reset},
                "secondary": {"used_percent": 40.0, "window_minutes": 10080, "resets_at": reset + 86400}}}}) + "\n")
        journey.admit(limited, topic=8)
        wait(lambda: journey.has("Codex reply to: " + limited, 8))
        assert not entries(claude_log, limited), "Claude never receives a Codex topic's original"
        assert fallbacks() == 0
        print("PASS Codex window full: the original stayed on Codex")

        # Muse at its provider quota: it stays on Muse. Without a selected Muse
        # quota continuation the original stays saved for the human.
        muse = "Muse exhausted: question."
        journey.keys.append(muse)
        muse_plan.write_text(json.dumps({muse: [f"provider_quota_exhausted:{RESET}", "ok"]}))
        journey.admit(muse, topic=9)
        wait(lambda: waiting(9, "Muse"))
        assert "escribime de nuevo" in waiting(9, "Muse")[0], waiting(9, "Muse")
        # Past the reset: the saved original is not redelivered by itself (the
        # notice asks the human to write again, so a resend is not a duplicate).
        time.sleep(RESET + 20)
        assert [e["step"] for e in entries(muse_log, muse)] == [f"provider_quota_exhausted:{RESET}"], \
            entries(muse_log, muse)
        assert not journey.has("Reply to: " + muse, 9)
        assert not entries(claude_log, muse) and not codex(muse), "no other provider is called"
        assert len(waiting(9, "Muse")) == 1 and fallbacks() == 0
        print("PASS Muse limited: no other provider answered; the human heard once")

        # The Codex-served general at the OpenAI usage limit: the refused
        # original waits, the human hears once that it resumes by itself, and
        # it continues on the same Codex thread after the reset. Claude is
        # never called, although a Claude worker is configured and has room.
        alone = "General: Codex limit question."
        journey.keys.append(alone)
        journey.usage_limited[alone] = (sessions / "rollout-limits.jsonl", int(time.time()) + 8)
        journey.admit(alone, topic=1)
        wait(lambda: len(waiting(1, "Codex")) == 1)
        assert "voy a intentar retomarlo automáticamente" in waiting(1, "Codex")[0], waiting(1, "Codex")
        assert "Si una hora después de ese horario no tenés respuesta, escribime de nuevo." in waiting(1, "Codex")[0]
        assert len(codex(alone)) == 1 and not entries(claude_log, alone)
        wait(lambda: journey.has("Codex reply to: " + alone, 1), seconds=RESET + 60)
        resumed = codex(alone)
        assert len(resumed) == 2 and "[Gateway quota continuation" in resumed[1]["text"], resumed
        assert resumed[1]["params"]["threadId"] == resumed[0]["params"]["threadId"], "same Codex thread"
        assert not entries(claude_log, alone) and len(waiting(1, "Codex")) == 1
        assert ("continued", "codex") in journey.row("SELECT state,continued_via FROM general_quota_refusals")
        assert fallbacks() == 0
        print("PASS general Codex limit: continued once on Codex after the reset, never on Claude")
    finally:
        journey.close()


if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    run(str(Path(sys.argv[1]).resolve()))
