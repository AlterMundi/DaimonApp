#!/usr/bin/env python3
"""A committed Claude topic workspace move settles and resumes the same session.

Isolated Gateway, synthetic Telegram and Codex app server, and a synthetic
Claude worker that keeps a fake native transcript under a fake configuration
directory keyed by its working directory, as Claude does. The journey:
a Claude turn in the shared directory, then prepare, commit and settle the
topic into its own folder, then a routed turn that resumes the same native
session from the moved transcript in the new directory. Zero model calls.
"""
import json
from pathlib import Path
import re
import sys

import continuity_observation
from conversation_routing_io import CanonicalRouting

BEING = "dm:being:v1:" + "A" * 43
BODY = "embodiment:fixture"
MIGRATION = "018f0c7e-0000-7000-8000-00000000e2e1"
WORKER = r'''
import json
import pathlib
import re
import shutil
import sys

log, config = map(pathlib.Path, sys.argv[1:3])

def transcript(workspace, native):
    return config / "projects" / re.sub(r"[^A-Za-z0-9-]", "-", workspace) / (native + ".jsonl")

def record(entry):
    with log.open("a") as output:
        output.write(json.dumps(entry) + "\n")

if "--observe-models" in sys.argv:
    print(json.dumps([{"value": "opus", "resolved": "claude-opus-5-5"}]))
    sys.exit(0)
if "--observe-runtime" in sys.argv or "--observe-failover" in sys.argv:
    print("{}")
    sys.exit(0)
if "--console-workspace-settle" in sys.argv:
    request = json.loads(sys.stdin.readline())
    record({"settle": request, "argv": sys.argv[3:]})
    refuse = config / "refuse-settle"
    if refuse.exists():
        refuse.unlink()
        print(json.dumps({"schema": "daimon-gateway.claude-workspace-settle/v1", "settled": False,
                          "reason": "console_client_attached", "effects": False}))
        sys.exit(0)
    old = transcript(request["from"], request["sessionId"])
    new = transcript(request["workspace"], request["sessionId"])
    result = "already"
    if old.exists():
        new.parent.mkdir(parents=True, exist_ok=True)
        shutil.move(str(old), str(new))
        result = "relocated"
    print(json.dumps({"schema": "daimon-gateway.claude-workspace-settle/v1", "settled": True,
                      "topicId": request["topicId"], "workspace": request["workspace"],
                      "from": request["from"], "sessionId": request["sessionId"], "profile": "selected",
                      "consoleStopped": False, "restarted": None,
                      "transcripts": [{"config": "fixture", "result": result}],
                      "transcriptInWorkspace": new.is_file()}))
    sys.exit(0)
packet = json.loads(sys.stdin.readline())
ids = {key: packet[key] for key in ("schema", "inputId", "sessionId")}
workspace = packet.get("workspace")
resume = packet.get("resume")
native = resume["sessionId"] if resume else packet["freshNativeSessionId"]
path = transcript(workspace, native)
entry = {"input": packet["inputId"], "native": native, "resumed": bool(resume), "workspace": workspace,
         "relocation": packet.get("relocation"), "transcript_present": path.is_file(),
         "access": packet.get("routedHostAccess"), "text": packet.get("text", "")}
record(entry)
if resume and not path.is_file():
    print(json.dumps(dict(ids, type="outcome", outcome={"phase": "not_submitted",
        "reason": "claude_resume_session_missing"})), flush=True)
    sys.exit(0)
print(json.dumps(dict(ids, type="prepare_submission", nativeSessionId=native, workspace=workspace,
                      sessionScope="a" * 64, inputAcceptance=True)), flush=True)
decision = json.loads(sys.stdin.readline())
assert decision["committed"], decision
path.parent.mkdir(parents=True, exist_ok=True)
with path.open("a") as output:
    output.write(json.dumps({"sessionId": native, "cwd": workspace, "input": packet["inputId"]}) + "\n")
if decision.get("observeAcceptance"):
    print(json.dumps(dict(ids, type="input_accepted", nativeSessionId=native)), flush=True)
print(json.dumps(dict(ids, type="outcome", outcome={
    "phase": "completed", "sessionId": native, "text": "Settle fixture reply " + str(len(path.read_text().splitlines()))})),
    flush=True)
'''


def run(binary):
    journey = CanonicalRouting(binary)
    try:
        journey.start()
        for topic in (1, 7):
            journey.admit("Seed the synthetic topic.", topic=topic)
            journey.wait(lambda: journey.has("Initial goal turn delivered.", topic))
            journey.idle()
        journey.stop()
        root = journey.root
        worker, log, config_dir = root / "settle-worker.py", root / "claude.jsonl", root / "claude-config"
        worker.write_text(WORKER)
        profile = root / "claude-profile.json"
        profile.write_text("{}")
        folders = root / "topic-folders"
        folders.mkdir(mode=0o700)
        host = root / "settle-host.py"
        host.write_text("import json,sys\nassert sys.argv[1:] == ['--body-status']\nprint(" +
                        repr(json.dumps({"schema": "dm.runtime.status/v1", "integrity": "ok",
                             "being_ref": BEING, "manifest_hash": "a" * 64,
                             "local_origin": {"embodiment_id": BODY, "incarnation_id": "fixture"}})) + ")\n")
        config = journey.config.read_text().replace(
            "\n[interaction]\n", "\n[interaction]\ntopic_workspace_root=" + json.dumps(str(folders)) + "\n", 1)
        config += journey.target_config.replace('name="Alpha"', 'name="Alpha"\nharness="claude"')
        config += f"""
[interaction.claude_foreground]
worker_command={json.dumps([sys.executable, str(worker), str(log), str(config_dir), "--profile", str(profile)])}
interaction_direct=true
[interaction.claude_foreground.transport]
command={json.dumps([sys.executable, str(host)])}
source={{kind="body",being_ref="{BEING}",embodiment_id="{BODY}"}}
timeout_seconds=5
"""
        journey.config.write_text(config)
        journey.routing = True
        journey.start()
        journey.wait_control_socket(journey.socket)

        def entries():
            return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []

        def turns():
            return [e for e in entries() if "input" in e]

        def owner(*args, ok=True):
            return journey.read("topics", "workspace", *args, ok=ok)

        first = "Settle journey: work in the shared directory."
        journey.admit(first, topic=7)
        journey.wait(lambda: journey.has("Settle fixture reply 1", 7), seconds=60)
        journey.idle()
        (session, previous), = journey.row("SELECT id,cwd FROM sessions WHERE thread_id=7")
        native = turns()[-1]["native"]
        assert turns()[-1]["workspace"] == previous, turns()[-1]
        print("PASS a Claude turn wrote its transcript under the shared directory's project key")

        plan = owner("plan", "7", str(session))["result"]
        assert plan["harness"] == "claude" and plan["active"] is False, plan
        prepared = owner("prepare", "7", str(session), MIGRATION)["result"]
        assert prepared["state"] == "prepared" and prepared["native_session"] == native, prepared
        target = prepared["target_cwd"]
        assert Path(target).is_dir() and target != previous
        committed = owner("commit", "7", str(session), MIGRATION)["result"]
        assert committed["state"] == "committed" and committed["working_directory"] == target, committed
        assert committed["native_resume_pending"] is True
        print("PASS prepare and commit switched the topic directory and kept the native session")

        # A refusal before any effect leaves the migration abortable.
        config_dir.mkdir(exist_ok=True)
        (config_dir / "refuse-settle").touch()
        early = owner("settle", "7", str(session), MIGRATION)["result"]
        assert early["console"]["settled"] is False and early["console_settle"] == "none", early
        print("PASS a settle refused before any effect left abort available")
        settled = owner("settle", "7", str(session), MIGRATION)["result"]
        request = [e for e in entries() if "settle" in e]
        assert len(request) == 2 and request[0]["settle"] == request[1]["settle"], request
        assert request[1]["settle"] == {"topicId": str(session), "workspace": target, "from": previous,
                                        "sessionId": native}, request
        assert request[1]["argv"] == ["--console-workspace-settle", str(profile)], request
        assert settled["console_settle"] == "settled" and settled["console"]["settled"] is True, settled
        refused = journey.read("topics", "workspace", "abort", "7", str(session), MIGRATION, ok=False)
        assert "recover forward" in json.dumps(refused), refused
        assert journey.row("SELECT cwd FROM sessions WHERE id=?", (session,)) == [(target,)]
        print("PASS settle ran the selected Claude worker once and fenced abort")

        second = "Settle journey: continue in the topic folder."
        journey.admit(second, topic=7)
        journey.wait(lambda: journey.has("Settle fixture reply 2", 7), seconds=60)
        resumed = turns()[-1]
        assert resumed["native"] == native and resumed["resumed"], resumed
        assert resumed["workspace"] == target and resumed["transcript_present"], resumed
        # Gateway names the exact relocation while the move is pending.
        assert resumed["relocation"] == {"sessionId": native, "from": previous}, resumed
        moved = config_dir / "projects" / re.sub(r"[^A-Za-z0-9-]", "-", target) / (native + ".jsonl")
        assert len(moved.read_text().splitlines()) == 2
        assert not (config_dir / "projects" / re.sub(r"[^A-Za-z0-9-]", "-", previous) / (native + ".jsonl")).exists()
        journey.idle()
        readback = journey.row("SELECT state FROM topic_workspace_migrations WHERE id=?", (MIGRATION,))
        assert readback == [("committed",)]
        done = journey.row("SELECT count(*) FROM turns WHERE session_id=? AND status='completed' "
                           "AND native_thread_id=? AND id>(SELECT committed_after_turn FROM "
                           "topic_workspace_migrations WHERE id=?)", (session, native, MIGRATION))
        assert done[0][0] >= 1, done
        print("PASS the routed turn resumed the same native session from the moved transcript")

        # J8 class F9 (core-spec §2.1 rule 5): the general conversation served
        # by Claude. A workspace migration names Claude, not a default Codex,
        # and is refused before any change, so the console is never stranded
        # in the old directory; the conversation keeps its own workspace.
        journey.stop()
        journey.config.write_text(journey.config.read_text().replace(
            "\n[interaction]\n", '\n[interaction]\ngeneral_harness="claude"\n', 1))
        journey.start()
        journey.wait_control_socket(journey.socket)
        store = journey.root / "state.sqlite"
        before = continuity_observation.export(journey.binary, store, 1)["contract"]["workspace"]
        (general,), = journey.row("SELECT id FROM sessions WHERE thread_id=1")
        plan = owner("plan", "1", str(general))["result"]
        assert plan["harness"] == "claude", plan
        general_migration = "018f0c7e-0000-7000-8000-0000000000f9"
        refused = owner("prepare", "1", str(general), general_migration, ok=False)
        assert "general conversation" in json.dumps(refused), refused
        bundle = continuity_observation.export(journey.binary, store, 1)
        assert bundle["contract"]["workspace"]["path"] == before["path"], (before, bundle["contract"]["workspace"])
        assert not bundle["tables"].get("topic_workspace_migrations", {}).get("rows"), "no migration record"
        print("PASS the Claude-served general's workspace migration names Claude and is refused before any change")
    finally:
        journey.close()


if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    run(str(Path(sys.argv[1]).resolve()))
