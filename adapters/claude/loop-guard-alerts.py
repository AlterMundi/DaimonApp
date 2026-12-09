#!/usr/bin/env python3
"""Raise CompAII's alerts for loop-guard pauses and stops, outside the hook.

  loop-guard-alerts.py --config ALERTS_CONFIG [--root CONSOLE_ROOT] [--release DIR]

The console hook never calls the network: each pause or stop of the loop guard
(human-waiting-hook.py spool_alert) is appended to the console's
loop-guard-alerts.jsonl. This finite drain, run periodically, opens one
daimon-alerts incident per console session (later pauses of the same session
are deduplicated) and resolves it without notice once the session resumes: a
typed prompt (the tool guard's fresh window) after the pause, or another
native session. ALERTS_CONFIG is the existing scoped producer configuration
(base_url, token_file, producer_id, receiving_scope, resource_ref), as used by
scripts/goal_recovery_alerts.py. A publish failure leaves the spool and state
untouched for the next run.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import sys
import time

SPOOL = "loop-guard-alerts.jsonl"
STATE = "loop-guard-alerts.state.json"
TOOL_GUARD = "tool-guard.json"
CONSOLE_ROOT = Path.home() / ".local/state/dm-claude-console"
PROBE = ".loop-guard-probe.json"
PROBE_EVERY = 30 * 60
DECIDER_EVENTS = {"decider_failure", "decider_ok"}
LABELS = {"goal_review": "a native goal keeps running without human input; review whether it should",
          "decider_failure": "the loop-guard decider (Haiku) failed; goals and turns fall back to the fail rule",
          "goal_loop": "a native goal was paused after automatic continuations judged a loop or past the cap",
          "goal_repeating": "a native goal was paused after near-identical replies",
          "tool_loop_stop": "a turn was stopped after repeated identical tool results or a loop verdict",
          "velocity": "a session relaunching itself every few seconds was stopped"}


def clean(text, limit):
    return re.sub(r"[\x00-\x1f\x7f]+", " ", text).strip()[:limit] or "-"


def read_json(path):
    try:
        return json.loads(Path(path).read_text())
    except (OSError, ValueError):
        return None


def write_json(path, value):
    temp = Path(path).with_name(Path(path).name + ".tmp")
    fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as out:
        json.dump(value, out)
    os.replace(temp, path)


def payload(config, incident, revision, console, entry, now, state="open"):
    label = LABELS.get(entry.get("decision"), "the loop guard stopped a session")
    facts = ", ".join(f"{key} {entry[key]}" for key in ("cause", "verdict", "continuations", "repeats", "calls")
                      if isinstance(entry.get(key), (int, str)) and not isinstance(entry.get(key), bool))
    # Label, counts and cause only; transcript text stays in the local decisions log.
    summary = clean(f"Loop guard, Claude console {console}: {label}." + (f" ({facts})" if facts else ""), 280)
    return {"schema": "daimon-alerts/v1", "producer_id": config["producer_id"], "incident_id": incident,
            "operation_id": incident, "revision": revision, "receiving_scope": config["receiving_scope"],
            "phase": "loop_guard", "resource_ref": config["resource_ref"],
            "severity": "warning" if state == "open" else "info", "problem_code": "worker_stalled",
            "summary": summary,
            "action": ("Judge whether the pause was right. The session keeps its work; any message in its "
                       "conversation resumes it. Nothing was cleared or deleted."),
            "source_at": int(entry.get("at") or now), "updated_at": now, "processing_state": state,
            "work_preserved": True}


def resumed(directory, open_incident):
    guard = read_json(Path(directory) / TOOL_GUARD) or {}
    if guard.get("session") not in (None, open_incident["session"]):
        return True
    return isinstance(guard.get("started"), (int, float)) and guard["started"] > open_incident["at"]


def drain_console(directory, config, publish, now=None):
    """Process one console; returns the number of incidents published."""
    now = int(time.time()) if now is None else now
    directory = Path(directory)
    state = read_json(directory / STATE) or {"offset": 0, "open": None}
    published = 0
    spool = directory / SPOOL
    raw = b""
    if spool.exists():
        with open(spool, "rb") as stream:
            stream.seek(state["offset"])
            raw = stream.read()
    end = raw.rfind(b"\n") + 1
    for line in raw[:end].splitlines():
        try:
            entry = json.loads(line)
        except ValueError:
            continue
        if entry.get("decision") in DECIDER_EVENTS:
            # One decider incident per console, open until a call succeeds again.
            failing = state.get("decider")
            if entry["decision"] == "decider_failure" and not failing:
                digest = hashlib.sha256(f"{directory.name}:decider:{entry.get('at')}".encode()).hexdigest()
                incident = f"loop-guard-decider-{re.sub('[^A-Za-z0-9_-]', '-', directory.name)[:32]}-{digest[:12]}"
                body = payload(config, incident, 1, directory.name, entry, now)
                publish(config, body)
                published += 1
                state["decider"] = {"revision": 1, "payload": body}
            elif entry["decision"] == "decider_ok" and failing:
                publish(config, dict(failing["payload"], revision=failing["revision"] + 1, updated_at=now,
                                     processing_state="resolved", severity="info"))
                published += 1
                state["decider"] = None
            continue
        current = state["open"]
        if current and current["session"] == entry.get("session"):
            continue  # one incident per session
        if current:
            publish(config, dict(current["payload"], revision=current["revision"] + 1, updated_at=now,
                                 processing_state="resolved", severity="info"))
            published += 1
        digest = hashlib.sha256(f"{directory.name}:{entry.get('session')}:{entry.get('at')}".encode()).hexdigest()
        incident = f"loop-guard-{re.sub('[^A-Za-z0-9_-]', '-', directory.name)[:40]}-{digest[:16]}"
        body = payload(config, incident, 1, directory.name, entry, now)
        publish(config, body)
        published += 1
        state["open"] = {"incident": incident, "revision": 1, "session": entry.get("session"),
                         "at": int(entry.get("at") or now), "payload": body}
    state["offset"] += end
    current = state["open"]
    if current and resumed(directory, current):
        publish(config, dict(current["payload"], revision=current["revision"] + 1, updated_at=now,
                             processing_state="resolved", severity="info"))
        published += 1
        state["open"] = None
    write_json(directory / STATE, state)
    return published


def active_goal(directory, guard):
    try:
        transcript = (Path(directory) / "transcript-path").read_text().strip()
    except OSError:
        return False
    return bool(transcript) and guard.goal_state(transcript) is not None


def probe(root, release, now=None, every=PROBE_EVERY, guard=None):
    """At most every EVERY seconds, and only while some console has an active
    native goal: one tiny decider call. A failure is alerted through that
    console's spool (the decider's own failure path); success resolves it."""
    now = int(time.time()) if now is None else now
    marker = Path(root) / PROBE
    last = (read_json(marker) or {}).get("at", 0)
    if now - last < every:
        return None
    if guard is None:
        spec = importlib.util.spec_from_file_location(
            "human_waiting_hook", Path(release) / "adapters" / "claude" / "human-waiting-hook.py")
        guard = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(guard)
    def routable(directory):
        # The probe runs in the drain's environment: only consoles whose pool
        # it can reach (a seat-proxied console's route is not ours to use).
        try:
            guard.pool_path(directory)
            return True
        except Exception:  # noqa: BLE001
            return False
    consoles = [d for d in sorted(Path(root).iterdir())
                if d.is_dir() and (d / "settings.json").exists() and active_goal(d, guard) and routable(d)]
    if not consoles:
        return None
    evidence = {"goal": "Health probe: answer progress.", "last_replies": ["Probe step 1 wrote a.txt.",
                "Probe step 2 wrote b.txt."], "recent_actions": [], "repeated_tool_errors": []}
    try:
        verdict = guard.ask_decider(evidence, str(consoles[0]))[0]
        result = {"at": now, "ok": True, "verdict": verdict}
    except Exception as error:  # noqa: BLE001 - alerted by the decider's failure path
        result = {"at": now, "ok": False, "cause": getattr(error, "cause", type(error).__name__)}
    write_json(marker, result)
    return result


def publisher(release):
    sys.path.insert(0, str(release))
    from dashboard.alerts import Client, identifier
    from dashboard.alerts_contract import validate

    def publish(config, value):
        validate(value, "IncidentInput")
        for key in ("producer_id", "receiving_scope", "resource_ref"):
            if identifier(value[key]) != identifier(config[key]):
                raise ValueError("projection_binding_changed")
        return Client(config).call("PUT", "/v1/incidents/" + value["producer_id"] + "/" + value["incident_id"],
                                   "Acceptance", value)
    return publish


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument("--config", required=True)
    parser.add_argument("--root", default=str(CONSOLE_ROOT))
    parser.add_argument("--release", default=str(Path(__file__).resolve().parents[2]))
    args = parser.parse_args(argv)
    try:
        sys.path.insert(0, str(args.release))
        from dashboard.private_state import read_json as private_json
        config = private_json(Path(args.config))
        publish = publisher(args.release)
    except Exception:  # noqa: BLE001 - no credential-bearing text in logs
        print("loop-guard alerts: configuration unavailable", file=sys.stderr)
        return 1
    try:
        probe(args.root, args.release)
    except Exception:  # noqa: BLE001 - the probe never blocks the drain
        print("loop-guard alerts: decider probe could not run", file=sys.stderr)
    failed = 0
    for spool in sorted(Path(args.root).glob(f"*/{SPOOL}")):
        try:
            drain_console(spool.parent, config, publish)
        except Exception:  # noqa: BLE001 - retried next run, state untouched
            failed += 1
    if failed:
        print(f"loop-guard alerts: {failed} console(s) not published; retained for the next run", file=sys.stderr)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
