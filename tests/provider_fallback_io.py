#!/usr/bin/env python3
"""An exhausted provider never makes the paired human wait.

Claude with every pool slot limited answers through Codex; Codex at its usage
limit answers through Claude; a Muse topic answers through whichever of
Claude or Codex has capacity. The original reaches the fallback exactly once,
the human hears once in plain language, and the topic returns to its native
session at the reset with a seed of what happened meanwhile. Telegram, the
Codex app server and the Claude/Muse workers are synthetic; zero model calls.
"""
import json
from pathlib import Path
import re
import sys
import threading
import time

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
         "access": packet.get("routedHostAccess"), "text": text, "workspace": packet.get("workspace")}
with log.open("a") as output:
    output.write(json.dumps(entry) + "\n")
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


class Fallback(CanonicalRouting):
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
    journey = Fallback(binary)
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
        config += "[interaction.provider_fallback]\nmin_wait_seconds=5\n"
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

        def notices(topic, provider):
            return [t for t in topic_texts(topic) if t.startswith(f"Las cuentas de {provider} están agotadas")]

        def fallback(topic):
            rows = journey.row("SELECT f.state,f.native,f.fallback FROM provider_fallbacks f "
                               "JOIN sessions s ON s.id=f.session_id WHERE s.thread_id=? "
                               "ORDER BY f.started_at DESC LIMIT 1", (topic,))
            return rows[0] if rows else None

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

        def cwd(topic):
            return journey.row("SELECT cwd FROM sessions WHERE thread_id=?", (topic,))[0][0]

        def same_dir(path, expected):
            return path is not None and Path(path).resolve() == Path(expected).resolve()

        # A provider switch keeps the topic's own workspace: the database
        # directory, every worker start and every Codex turn use it.
        workspaces = {topic: cwd(topic) for topic in (7, 8, 9)}

        # Claude -> Codex: every pool slot is limited.
        first, during, after = ("Claude exhausted: first question.", "Claude exhausted: follow-up.",
                                "Claude back: next question.")
        journey.keys += [first, during, after]
        claude_plan.write_text(json.dumps({first: [f"claude_account_limited:{RESET}"]}))
        journey.admit(first, topic=7)
        wait(lambda: journey.has("Codex reply to: " + first, 7))
        assert [e["step"] for e in entries(claude_log, first)] == [f"claude_account_limited:{RESET}"], \
            "the refused original never reached Claude and is not retried there"
        assert len(codex(first)) == 1 and codex(first)[0]["method"] == "turn/start", "delivered once to Codex"
        seed = journey.history(codex(first)[0])
        assert "Provider fallback. Claude is exhausted" in seed, seed[:400]
        assert fallback(7) == ("active", "claude", "codex")
        wait(lambda: notices(7, "Claude"))
        print("PASS Claude->Codex: the original was delivered once to Codex with a continuity seed")

        journey.admit(during, topic=7)
        wait(lambda: journey.has("Codex reply to: " + during, 7))
        assert not entries(claude_log, during), "Claude is not called while it is exhausted"
        assert codex(during)[0]["params"].get("clientUserMessageId", "").startswith("telegram:")
        assert codex(during)[0]["params"]["threadId"] == codex(first)[0]["params"]["threadId"], \
            "the fallback keeps one Codex session"
        assert len(notices(7, "Claude")) == 1, "the human hears once"
        print("PASS Claude->Codex: later originals stay on the same fallback session")

        wait(lambda: fallback(7)[0] == "returned", seconds=RESET + 40)
        journey.admit(after, topic=7)
        wait(lambda: journey.has("Reply to: " + after, 7))
        back = [e for e in entries(claude_log, after) if e["step"] == "ok"]
        assert len(back) == 1 and back[0]["seed"], back
        assert "Provider fallback ended" in back[0]["seed"] and during in back[0]["seed"], back[0]["seed"]
        assert not codex(after)
        assert cwd(7) == workspaces[7]
        assert all(same_dir(e["workspace"], workspaces[7]) for key in (first, after)
                   for e in entries(claude_log, key)), (entries(claude_log, first), entries(claude_log, after))
        assert all(same_dir(t["params"]["cwd"], workspaces[7]) for key in (first, during) for t in codex(key)
                   if t["method"] == "turn/start"), [t["params"].get("cwd") for t in codex(first) + codex(during)]
        print("PASS Claude->Codex return: the native Claude session received the fallback seed")
        print("PASS Claude->Codex->Claude kept the topic workspace for every worker and Codex turn")

        # Codex -> Claude: the current Codex window is at its limit.
        limited, recovered = "Codex exhausted: question.", "Codex back: question."
        journey.keys += [limited, recovered]
        sessions = root / "codex-home" / "sessions"
        sessions.mkdir(parents=True, exist_ok=True)
        reset = int(time.time()) + RESET
        (sessions / "rollout-limits.jsonl").write_text(json.dumps({
            "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "payload": {"type": "token_count", "rate_limits": {
                "primary": {"used_percent": 100.0, "window_minutes": 300, "resets_at": reset},
                "secondary": {"used_percent": 40.0, "window_minutes": 10080, "resets_at": reset + 86400}}}}) + "\n")
        journey.admit(limited, topic=8)
        wait(lambda: journey.has("Reply to: " + limited, 8))
        assert not codex(limited), "Codex never received the original"
        sent = [e for e in entries(claude_log, limited) if e["step"] == "ok"]
        assert len(sent) == 1 and not sent[0]["resumed"], sent
        assert sent[0]["seed"] and "Provider fallback. Codex is exhausted" in sent[0]["seed"], sent
        assert fallback(8) == ("active", "codex", "claude")
        wait(lambda: len(notices(8, "Codex")) == 1)
        print("PASS Codex->Claude: the original went to Claude once, before Codex saw it")

        wait(lambda: fallback(8)[0] == "returned", seconds=RESET + 40)
        journey.admit(recovered, topic=8)
        wait(lambda: journey.has("Codex reply to: " + recovered, 8))
        assert not entries(claude_log, recovered)
        history = journey.history(codex(recovered)[0])
        assert "Provider fallback ended" in history and limited in history, history[:600]
        assert cwd(8) == workspaces[8]
        assert all(same_dir(e["workspace"], workspaces[8]) for e in entries(claude_log, limited)), \
            entries(claude_log, limited)
        assert all(same_dir(t["params"]["cwd"], workspaces[8]) for t in codex(recovered)
                   if t["method"] == "turn/start"), [t["params"].get("cwd") for t in codex(recovered)]
        print("PASS Codex->Claude return: the native Codex session received the fallback seed")
        print("PASS Codex->Claude->Codex kept the topic workspace for every worker and Codex turn")

        # Muse -> the harness with capacity (Claude).
        muse = "Muse exhausted: question."
        journey.keys.append(muse)
        muse_plan.write_text(json.dumps({muse: [f"provider_quota_exhausted:{RESET}"]}))
        journey.admit(muse, topic=9)
        wait(lambda: journey.has("Reply to: " + muse, 9))
        assert [e["step"] for e in entries(muse_log, muse)] == [f"provider_quota_exhausted:{RESET}"]
        assert [e["step"] for e in entries(claude_log, muse)] == ["ok", "committed"]
        assert not codex(muse)
        assert fallback(9) == ("active", "muse", "claude")
        wait(lambda: len(notices(9, "Muse")) == 1)
        print("PASS Muse->Claude: the original reached the available harness once")
        assert cwd(9) == workspaces[9]
        assert all(same_dir(e["workspace"], workspaces[9])
                   for e in entries(muse_log, muse) + entries(claude_log, muse)), \
            (entries(muse_log, muse), entries(claude_log, muse))
        print("PASS Muse->Claude kept the topic workspace for both workers")

        # The general conversation (Codex-served) at the OpenAI usage limit.
        refused, follow, back = ("General: Codex limit question.", "General: follow-up while Codex is out.",
                                 "General: Codex back question.")
        journey.keys += [refused, follow, back]
        claude_plan.write_text(json.dumps({refused: ["ok"], follow: ["ok"]}))
        journey.usage_limited[refused] = (sessions / "rollout-limits.jsonl", int(time.time()) + RESET)
        journey.admit(refused, topic=1)
        wait(lambda: [e for e in entries(claude_log, refused) if e["step"] == "committed"])
        assert len(codex(refused)) == 1, "Codex refused it once and is not asked again while exhausted"
        sent = [e for e in entries(claude_log, refused) if e["step"] == "ok"]
        assert len(sent) == 1, sent
        assert sent[0]["human"] is False and sent[0]["routed"] and sent[0]["access"], sent[0]
        assert "[Gateway quota continuation" in sent[0]["text"] and refused in sent[0]["text"], sent[0]["text"]
        assert sent[0]["seed"] and "Provider fallback. Codex is exhausted" in sent[0]["seed"], sent[0]
        assert fallback(1) == ("active", "codex", "claude")
        wait(lambda: journey.has("Reply to: " + refused, 1))
        assert journey.has("You · continued after the Codex usage limit", 1)
        wait(lambda: len(notices(1, "Codex")) == 1)
        assert journey.row("SELECT state,continued_via FROM general_quota_refusals") == [("continued", "claude")]
        print("PASS general Codex limit: the refused original continued once on Claude, with its seed")

        journey.admit(follow, topic=1)
        wait(lambda: journey.has("Reply to: " + follow, 1))
        assert not codex(follow), "Codex is not called while it is exhausted"
        later = [e for e in entries(claude_log, follow) if e["step"] == "ok"]
        assert len(later) == 1 and later[0]["human"] is True, later
        assert len(notices(1, "Codex")) == 1, "the human hears once"
        assert len([e for e in entries(claude_log, refused) if e["step"] == "ok"]) == 1, "continued once"
        print("PASS general Codex limit: later originals are answered by Claude, not held")

        wait(lambda: fallback(1)[0] == "returned", seconds=RESET + 40)
        journey.admit(back, topic=1)
        wait(lambda: journey.has("Codex reply to: " + back, 1))
        assert not entries(claude_log, back)
        history = journey.history(codex(back)[0])
        assert "Provider fallback ended" in history and follow in history, history[:600]
        print("PASS general Codex limit: the general returned to its Codex thread with the fallback seed")

        # No other provider has room: the refused original waits, the human
        # hears once that it resumes by itself, and it continues on Codex
        # after the reset, on the same Codex thread.
        alone = "General: Codex limit while Claude is out."
        journey.keys.append(alone)
        journey.row("INSERT INTO provider_exhaustion(harness,until,reason,observed_at) VALUES('claude',?,"
                    "'claude_account_limited',?) ON CONFLICT(harness) DO UPDATE SET until=excluded.until",
                    (int(time.time()) + 3600, time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())))
        journey.usage_limited[alone] = (sessions / "rollout-limits.jsonl", int(time.time()) + 8)
        journey.admit(alone, topic=1)
        waiting = lambda: [t for t in topic_texts(1) if t.startswith("Codex agotó su cuota")]
        wait(lambda: len(waiting()) == 1)
        assert "lo retomo automáticamente" in waiting()[0], waiting()
        assert len(codex(alone)) == 1 and not entries(claude_log, alone)
        wait(lambda: journey.has("Codex reply to: " + alone, 1), seconds=RESET + 60)
        resumed = codex(alone)
        assert len(resumed) == 2 and "[Gateway quota continuation" in resumed[1]["text"], resumed
        assert resumed[1]["params"]["threadId"] == resumed[0]["params"]["threadId"], "same Codex thread"
        assert not entries(claude_log, alone) and len(waiting()) == 1
        assert ("continued", "codex") in journey.row("SELECT state,continued_via FROM general_quota_refusals")
        print("PASS general Codex limit with no fallback: continued once on Codex after the reset")
    finally:
        journey.close()


if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    run(str(Path(sys.argv[1]).resolve()))
