#!/usr/bin/env python3
"""Deploy cut snapshot, recovery and follow-up for the Gateway rolling coordinator.

Nicolás, 2026-12-05 (original d3c3ca8c): deploy immediately, with a cut and
recovery if needed, while avoiding cuts where possible.

  snapshot OUT                         read-only: running/queued turns and in-flight
                                       instructions (ids, sessions, native threads)
  recover SNAPSHOT BIN PROFILE OUT     after the new Gateway serves:
      * a snapshot instruction now retained_unsent (known unsent) is re-admitted
        with the owner control "input recover-retained-telegram ID": same topic,
        same native session through the Gateway's own resume path;
      * uncertain/other instructions are recorded and NOT replayed;
      * each affected Claude session without a pending continuity seed gets ONE
        attributed Gateway continuity note ("cut by a deploy, continue from
        where you were"), consumed with its next turn. Other harnesses have no
        supported note channel; that is recorded, not invented.
  verify SNAPSHOT RECOVERY OUT MINUTES  bounded follow-up: each affected session's
                                       next turn after the roll, and its outcome.

Only instructions present in the snapshot are ever touched. Older retained
originals are not touched.
"""
import base64
import hashlib
import json
import sqlite3
import subprocess
import sys
import time
import uuid
from pathlib import Path

import os
DB = "file:" + os.environ.get("DAIMON_DEPLOY_JOURNAL", os.path.expanduser("~/.local/state/compaii-telegram/telegram.sqlite3")) + "?mode=ro"
CUT_TEXT = "Listener restarted before local collection completed"


def db():
    return sqlite3.connect(DB, uri=True, timeout=5)


def write(path, value):
    Path(path).write_text(json.dumps(value, indent=1, sort_keys=True) + "\n")
    Path(path).chmod(0o600)


def snapshot(out):
    with db() as c:
        turns = [dict(zip(("turn", "session", "status", "harness", "native_thread", "resident_attempt",
                           "started_at", "topic", "title"), r)) for r in c.execute(
            "SELECT t.id,t.session_id,t.status,t.execution_harness,t.native_thread_id,t.resident_attempt,"
            "t.started_at,s.thread_id,s.session_title FROM turns t JOIN sessions s ON s.id=t.session_id "
            "WHERE t.status IN ('running','queued') ORDER BY t.id")]
        instructions = []
        for iid, session, phase, doc in c.execute(
                "SELECT id,session_id,phase,doc FROM interaction_instructions "
                "WHERE phase IN ('submitting','steering','queued') ORDER BY rowid"):
            d = json.loads(doc)
            instructions.append({"instruction": iid, "session": int(session), "phase": phase,
                                 "local_turn": d.get("local_turn"), "native_thread": d.get("native_thread"),
                                 "topic": (d.get("target") or {}).get("thread_id"),
                                 "harness": (d.get("target_execution") or {}).get("harness")})
        max_turn = c.execute("SELECT max(id) FROM turns").fetchone()[0]
    value = {"schema": "compaii.gateway-deploy-cut-snapshot/v1", "at": time.time(),
             "max_turn": max_turn, "turns": turns, "instructions": instructions}
    write(out, value)
    print(json.dumps({"turns": len(turns), "instructions": len(instructions)}))
    return value


def control(binary, profile, *args, timeout=60):
    run = subprocess.run([binary, "--control", profile, *args], capture_output=True, text=True, timeout=timeout)
    try:
        reply = json.loads(run.stdout)
    except ValueError:
        reply = {"ok": False, "stdout": run.stdout[-400:]}
    if run.returncode:
        reply = {"ok": False, "error": (run.stderr or run.stdout)[-400:]}
    return reply


def note_text(release, at, session_turns, recovered, uncertain):
    lines = ["Gateway deploy note (operator: " + os.environ.get("DAIMON_DEPLOY_OPERATOR", "daimon-deploy") + f", release {release}).",
             f"The Gateway was replaced by a deploy at {time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(at))}."]
    if session_turns:
        lines.append("A turn running in this conversation was cut: local turn(s) "
                     + ", ".join(str(t) for t in session_turns) + ".")
    if recovered:
        lines.append("Original(s) known to be unsent were re-admitted to this same session: "
                     + ", ".join(recovered) + ".")
    if uncertain:
        lines.append("Original(s) with uncertain effects were NOT replayed: " + ", ".join(uncertain)
                     + ". Inspect their outcome before repeating any effect.")
    lines.append("Continue from where you were; nothing else changed in this conversation.")
    return "\n".join(lines)


def recover(snap_path, binary, profile, out):
    snap = json.loads(Path(snap_path).read_text())
    release = Path(binary).parent.name
    # Let the new Gateway finish its own startup recovery and adoption. The
    # isolated parity soak shortens this wait; a deploy keeps the default.
    time.sleep(float(os.environ.get("DAIMON_DEPLOY_RECOVER_SETTLE_SECONDS", "45")))
    result = {"schema": "compaii.gateway-deploy-cut-recovery/v1", "release": release,
              "started_at": time.time(), "turns": [], "instructions": [], "notes": []}
    affected = {}
    with db() as c:
        for t in snap["turns"]:
            row = c.execute("SELECT status,substr(coalesce(assistant_text,''),1,120) FROM turns WHERE id=?",
                            (t["turn"],)).fetchone()
            status, text = row if row else ("missing", "")
            cut = status == "failed" and text.startswith(CUT_TEXT)
            successor = None
            if cut:
                # Codex: the successor Gateway closes the local row and a new local turn
                # collects the same native execution (native_collections phase 'transferred').
                successor = c.execute(
                    "SELECT t.id,t.status FROM native_collections p JOIN turns t ON t.session_id=? AND t.id>? "
                    "JOIN native_collections n ON n.local_turn=t.id WHERE p.local_turn=? AND p.phase='transferred' "
                    "AND t.status IN ('running','completed') ORDER BY t.id LIMIT 1",
                    (t["session"], t["turn"], t["turn"])).fetchone()
                cut = successor is None
            outcome = ("cut" if cut else f"adopted_by_successor_collector:{successor[0]}:{successor[1]}" if successor
                       else "continued" if status in ("running", "queued") else status)
            result["turns"].append({**t, "after": status, "cut": cut, "outcome": outcome})
            if cut:
                affected.setdefault(t["session"], {"turns": [], "recovered": [], "uncertain": [],
                                                   "topic": t["topic"], "harness": t["harness"]})["turns"].append(t["turn"])
        phases = {i["instruction"]: c.execute("SELECT phase FROM interaction_instructions WHERE id=?",
                                              (i["instruction"],)).fetchone() for i in snap["instructions"]}
    for i in snap["instructions"]:
        phase = (phases[i["instruction"]] or ["missing"])[0]
        entry = {**i, "after": phase}
        slot = affected.setdefault(i["session"], {"turns": [], "recovered": [], "uncertain": [],
                                                  "topic": i["topic"], "harness": i["harness"]})
        if phase == "retained_unsent":
            reply = control(binary, profile, "input", "recover-retained-telegram", i["instruction"])
            entry["recovery"] = reply
            ok = reply.get("ok") is not False and (reply.get("result") or reply).get("recovered") is True
            entry["outcome"] = "re-admitted" if ok else "recovery_refused"
            if ok:
                slot["recovered"].append(i["instruction"])
        elif phase == "uncertain":
            entry["outcome"] = "uncertain_not_replayed"
            slot["uncertain"].append(i["instruction"])
        else:
            entry["outcome"] = phase  # accepted, still queued/submitting (adopted), cancelled...
        result["instructions"].append(entry)
    for session, slot in sorted(affected.items()):
        if not (slot["turns"] or slot["recovered"] or slot["uncertain"]):
            continue
        note = {"session": session, "topic": slot["topic"], "harness": slot["harness"]}
        if slot["harness"] != "claude":
            note["delivered"] = False
            note["reason"] = "no supported attributed note channel for this harness"
        else:
            text = note_text(release, snap["at"], slot["turns"], slot["recovered"], slot["uncertain"])
            mid = str(uuid.uuid5(uuid.NAMESPACE_OID, f"deploy-cut:{release}:{session}"))
            sha = hashlib.sha256(text.encode()).hexdigest()
            reply = control(binary, profile, "topics", "continuity", "stage", str(slot["topic"]), str(session),
                            mid, sha, base64.b64encode(text.encode()).decode())
            note.update(migration_id=mid, sha256=sha, reply=reply,
                        delivered=reply.get("ok") is not False)
        result["notes"].append(note)
    result["affected_sessions"] = sorted(s for s, v in affected.items() if v["turns"] or v["recovered"] or v["uncertain"])
    result["finished_at"] = time.time()
    write(out, result)
    print(json.dumps({"cut": [t["turn"] for t in result["turns"] if t["cut"]],
                      "re_admitted": [i["instruction"] for i in result["instructions"] if i.get("outcome") == "re-admitted"],
                      "uncertain": [i["instruction"] for i in result["instructions"] if i.get("outcome") == "uncertain_not_replayed"],
                      "notes": [(n["session"], n.get("delivered")) for n in result["notes"]]}))
    return result


def verify(snap_path, rec_path, out, minutes):
    snap = json.loads(Path(snap_path).read_text())
    rec = json.loads(Path(rec_path).read_text())
    sessions = set(rec.get("affected_sessions", []))
    deadline = time.monotonic() + 60 * float(minutes)
    seen = {}
    while sessions - set(seen) and time.monotonic() < deadline:
        with db() as c:
            for s in sessions - set(seen):
                row = c.execute("SELECT id,status,execution_harness FROM turns WHERE session_id=? AND id>? "
                                "AND status IN ('completed','failed','interrupted') ORDER BY id LIMIT 1",
                                (s, snap["max_turn"])).fetchone()
                if row:
                    seen[s] = {"turn": row[0], "status": row[1], "harness": row[2]}
        time.sleep(30)
    value = {"schema": "compaii.gateway-deploy-cut-verify/v1", "at": time.time(),
             "answered": {str(k): v for k, v in seen.items()},
             "no_next_turn_yet": sorted(sessions - set(seen))}
    write(out, value)
    print(json.dumps(value))


if __name__ == "__main__":
    cmd = sys.argv[1:2]
    if cmd == ["snapshot"] and len(sys.argv) == 3:
        snapshot(sys.argv[2])
    elif cmd == ["recover"] and len(sys.argv) == 6:
        recover(*sys.argv[2:6])
    elif cmd == ["verify"] and len(sys.argv) == 6:
        verify(*sys.argv[2:6])
    else:
        raise SystemExit(__doc__)
