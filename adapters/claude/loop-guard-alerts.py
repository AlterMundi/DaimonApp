#!/usr/bin/env python3
"""Raise CompAII's alerts for loop-guard pauses and stops, outside the hook.

  loop-guard-alerts.py --config ALERTS_CONFIG [--root CONSOLE_ROOT] [--release DIR]

The console hook never calls the network: each pause or stop of the loop guard
(human-waiting-hook.py spool_alert) is appended to the console's
loop-guard-alerts.jsonl. This finite drain, run periodically, opens one
daimon-alerts incident per console session (later pauses of the same session
are revisions of it) and resolves it without notice on a human message to
that topic (or, for a loop incident, a decider progress verdict); an automatic
turn never resolves it. ALERTS_CONFIG is the existing scoped producer configuration
(base_url, token_file, producer_id, receiving_scope, resource_ref), as used by
scripts/goal_recovery_alerts.py. A publish failure leaves the spool and state
untouched for the next run.

The same run also raises a stalled-topic incident (see evaluate_stalled): a
console that is not running a turn, whether stopped by the loop guard or just
idle, while Gateway still holds requests or originals for its topic older than
--stalled-minutes (default 30). Gateway state is read from its store opened
read-only; nothing is resumed, replayed or written there. --dry-run prints the
stalled-topic incidents it would publish, without publishing, writing state,
draining the spool or probing the decider.
"""
import argparse
from datetime import datetime, timezone
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import sqlite3
import sys
import time
import tomllib

SPOOL = "loop-guard-alerts.jsonl"
STATE = "loop-guard-alerts.state.json"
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
    facts = ", ".join(f"{key} {entry[key]}" for key in ("cause", "verdict", "continuations", "repeats", "calls",
                                                         "stops")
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


STOPS = {"goal_loop", "goal_repeating", "tool_loop_stop", "velocity"}


def _incident(directory, kind, entry):
    digest = hashlib.sha256(f"{directory.name}:{kind}:{entry.get('session')}:{entry.get('at')}".encode()).hexdigest()
    return f"loop-guard-{kind}-{re.sub('[^A-Za-z0-9_-]', '-', directory.name)[:32]}-{digest[:12]}"


def drain_console(directory, config, publish, now=None):
    """Process one console; returns the number of incident revisions published.

    Three tracks per console, each with at most one open incident: stops (any
    pause or stop of a session: a later stop of the same session publishes a
    new revision with the updated count), reviews (a goal still running at 12,
    24, ... continuations: a new revision per threshold) and decider failures.
    Stop and review incidents resolve once their session resumes; the decider
    incident once a call succeeds again."""
    now = int(time.time()) if now is None else now
    directory = Path(directory)
    state = read_json(directory / STATE) or {"offset": 0}
    tracks = state.setdefault("tracks", {})
    if state.get("open"):  # state written before tracks
        tracks["stop"] = {**state.pop("open"), "count": 1}
    if state.get("decider"):
        tracks["decider"] = state.pop("decider")
    state.pop("open", None), state.pop("decider", None)
    published = 0

    def put(value):
        nonlocal published
        publish(config, value)
        published += 1

    def resolve(name):
        track = tracks.pop(name)
        put(dict(track["payload"], revision=track["revision"] + 1, updated_at=now,
                 processing_state="resolved", severity="info"))

    def raise_or_update(name, kind, entry, count):
        track = tracks.get(name)
        if track and name != "decider" and track["session"] != entry.get("session"):
            resolve(name)
            track = None
        if track:
            body = dict(payload(config, track["payload"]["incident_id"], track["revision"] + 1, directory.name,
                                {**entry, "stops" if name == "stop" else "count": count}, now),
                        source_at=track["payload"]["source_at"])
            put(body)
            tracks[name] = {**track, "revision": track["revision"] + 1, "payload": body, "count": count}
        else:
            body = payload(config, _incident(directory, kind, entry), 1, directory.name,
                           {**entry, **({"stops": count} if name == "stop" else {})}, now)
            put(body)
            tracks[name] = {"revision": 1, "payload": body, "session": entry.get("session"),
                            "at": int(entry.get("at") or now), "count": count}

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
        decision = entry.get("decision")
        if decision == "decider_failure":
            if "decider" not in tracks:
                raise_or_update("decider", "decider", entry, 1)
        elif decision == "decider_ok":
            if "decider" in tracks:
                resolve("decider")
        elif decision == "goal_review":
            raise_or_update("review", "review", entry, entry.get("continuations"))
        elif decision in ("human_prompt", "decider_progress"):
            # A human message to this topic closes the session's open loop and
            # review incidents; a progress verdict closes its loop incident.
            # An automatic turn never closes either.
            for name in (("stop", "review") if decision == "human_prompt" else ("stop",)):
                if name in tracks and tracks[name]["session"] == entry.get("session"):
                    resolve(name)
        elif decision in STOPS:
            same = tracks.get("stop") and tracks["stop"]["session"] == entry.get("session")
            raise_or_update("stop", "stop", entry, (tracks["stop"]["count"] + 1) if same else 1)
    state["offset"] += end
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


STALLED_STATE = "topic-stalled.state.json"
STALLED_MINUTES = 30
# Revisions of an open stalled incident follow changes of its pending count,
# oldest item or console mode, at most one per this interval per topic.
STALLED_REVISION_SECONDS = 10 * 60
# Gateway phases of an instruction that was never handed to the native session.
PENDING_PHASES = ("queued", "submitting", "steering", "retained_unsent")


def instant(value):
    """Epoch seconds of a Gateway store time (RFC 3339 with nanoseconds, or @EPOCH)."""
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return int(value)
    if not isinstance(value, str) or not value:
        return None
    if value.startswith("@"):
        try:
            return int(value[1:])
        except ValueError:
            return None
    text = re.sub(r"(\.\d{6})\d+", r"\1", value.replace("Z", "+00:00"))
    try:
        moment = datetime.fromisoformat(text)
    except ValueError:
        return None
    return int((moment if moment.tzinfo else moment.replace(tzinfo=timezone.utc)).timestamp())


def gateway_db(release, override=None):
    if override:
        return Path(override)
    with open(Path(release) / "gateway.toml", "rb") as stream:
        return Path(tomllib.load(stream)["db_path"])


def gateway_snapshot(db_path, sessions):
    """Per Gateway session: title, pending items (kind, epoch), last completed
    and last settled turn, and whether a turn runs. Read-only: the store is
    opened with mode=ro and only SELECTs run."""
    sessions = sorted({int(s) for s in sessions})
    result = {}
    if not sessions:
        return result
    marks = ",".join("?" * len(sessions))
    db = sqlite3.connect(Path(db_path).resolve().as_uri() + "?mode=ro", uri=True, timeout=2)
    try:
        for sid, chat, thread, title in db.execute(
                f"SELECT id,chat_id,thread_id,session_title FROM sessions WHERE id IN ({marks})", sessions):
            result[sid] = {"title": title, "chat": chat, "thread": thread, "pending": [],
                           "completed_at": None, "running": False, "failure": None}
        phases = ",".join("?" * len(PENDING_PHASES))
        # Requests: Gateway instructions not yet handed to the session, except an
        # original Gateway already carried into a later turn as late context.
        for sid, created in db.execute(
                f"""SELECT i.session_id,s.created_at FROM interaction_instructions i
                    JOIN interaction_sources s ON s.id=i.input_id
                    WHERE i.session_id IN ({marks}) AND i.phase IN ({phases})
                    AND NOT (i.phase='retained_unsent'
                      AND json_extract(i.doc,'$.late_context.state') IS 'delivered_as_late_context')""",
                (*sessions, *PENDING_PHASES)):
            if sid in result and instant(created) is not None:
                result[sid]["pending"].append(("request", instant(created)))
        for sid, created in db.execute(
                f"""SELECT session_id,created_at FROM conversation_inputs
                    WHERE session_id IN ({marks}) AND phase='retained_unsent' AND retired=0""", sessions):
            if sid in result and instant(created) is not None:
                result[sid]["pending"].append(("request", instant(created)))
        # Originals held by a Stop for this topic.
        topics = {(v["chat"], v["thread"]): sid for sid, v in result.items()}
        for chat, thread, date, updated in db.execute(
                """SELECT json_extract(payload_json,'$.message.chat.id'),
                          json_extract(payload_json,'$.message.message_thread_id'),
                          json_extract(payload_json,'$.message.date'),updated_at
                   FROM incoming_updates WHERE status='stop_held' AND turn_id IS NULL"""):
            sid = topics.get((chat, thread))
            at = instant(date) or instant(updated)
            if sid is not None and at is not None:
                result[sid]["pending"].append(("original", at))
        for sid, status, completed, started, reason in db.execute(
                f"""SELECT t.session_id,t.status,t.completed_at,t.started_at,
                          (SELECT r.reason FROM turn_failure_reasons r WHERE r.turn_id=t.id)
                   FROM turns t WHERE t.id IN (
                     SELECT max(id) FROM turns WHERE session_id IN ({marks}) GROUP BY session_id, status='completed')
                   OR (t.session_id IN ({marks}) AND t.status='running')""", (*sessions, *sessions)):
            entry = result.get(sid)
            if entry is None:
                continue
            if status == "running":
                entry["running"] = True
            elif status == "completed":
                entry["completed_at"] = max(entry["completed_at"] or 0, instant(completed) or 0) or None
            elif status == "failed" and reason:
                entry["failure"] = {"reason": reason, "at": instant(completed) or instant(started)}
    finally:
        db.close()
    return result


def console_view(directory):
    """The console's own evidence: a turn marked active, the time of its last
    completed turn (events.jsonl ends with a Stop hook event) and whether the
    loop guard holds an open stop for it."""
    directory = Path(directory)
    events = directory / "events.jsonl"
    completed = None
    try:
        with open(events, "rb") as stream:
            stream.seek(max(0, events.stat().st_size - 4096))
            lines = stream.read().splitlines()
        if lines and json.loads(lines[-1]).get("hook_event_name") == "Stop":
            completed = int(events.stat().st_mtime)
    except (OSError, ValueError, AttributeError):
        pass
    guard = read_json(directory / STATE) or {}
    return {"active": (directory / "turn-active").exists(), "completed_at": completed,
            "loop_guard": bool((guard.get("tracks") or {}).get("stop"))}


def stalled_payload(config, track, topic, console, now, state="open"):
    count, oldest, mode = track["count"], track["oldest"], track["mode"]
    title = clean(topic.get("title") or f"topic {console}", 60)
    since = datetime.fromtimestamp(oldest, timezone.utc).strftime("%Y-%m-%d %H:%M")
    noun = "pending request" if count == 1 else "pending requests"
    how = "stopped by the loop guard" if mode == "loop_guard" else "idle (no turn running)"
    failure = track.get("failure")
    summary = clean(f"{title} (Claude console {console}) {how} with {count} {noun} since {since} UTC."
                    + (f" Last turn failed: {failure}." if failure else ""), 280)
    if mode == "loop_guard":
        action = (f"Resume the console of {title}: judge the loop-guard pause, "
                  + (f"restart its console session (its last turn failed: {failure}), " if failure else "")
                  + f"then send a message in its topic so the session continues and Gateway delivers the "
                  f"{count} retained items in order. Nothing was cleared, replayed or deleted.")
    else:
        action = (f"Process the queue of {title}: find why its console takes no turn "
                  + (f"({failure}) " if failure else "")
                  + f"and restart or resume it; Gateway delivers the {count} retained items once a turn "
                  "completes. Nothing was cleared, replayed or deleted.")
    return {"schema": "daimon-alerts/v1", "producer_id": config["producer_id"],
            "incident_id": track["incident_id"], "operation_id": track["operation_id"],
            "revision": track["revision"], "receiving_scope": config["receiving_scope"],
            "phase": "topic_stalled", "resource_ref": config["resource_ref"],
            "severity": "error" if state == "open" else "info", "problem_code": "worker_stalled",
            "summary": summary, "action": clean(action, 500), "source_at": track["source_at"],
            "updated_at": now, "processing_state": state, "work_preserved": True}


def evaluate_stalled(directory, config, publish, topic, now=None, minutes=STALLED_MINUTES, write=True):
    """Stalled-topic rule for one console; returns the revisions published.

    Pending work is what Gateway still holds for the topic (requests never
    handed to the session, originals held by a Stop) that arrived after the
    topic's last completed turn (Gateway's turns or the console's own Stop
    event). The topic is stalled when no turn runs and the oldest such item is
    older than MINUTES. One incident per stall episode: operation_id
    topic-stalled-<session>, incident_id topic-stalled-<session>-<oldest epoch>
    (the service never reopens a resolved incident). It gains a revision only
    when count, oldest item or mode changed, at most every
    STALLED_REVISION_SECONDS, and resolves once the topic completes a turn
    after its oldest item or nothing is pending."""
    now = int(time.time()) if now is None else now
    directory = Path(directory)
    console = console_view(directory)
    state = read_json(directory / STALLED_STATE) or {}
    track = state.get("open")
    topic = topic or {"pending": [], "completed_at": None, "running": False}
    completed = max(topic.get("completed_at") or 0, console["completed_at"] or 0) or None
    pending = sorted(at for _, at in topic.get("pending", []) if completed is None or at > completed)
    published = []

    def put(value):
        publish(config, value)
        published.append(value)

    if track:
        if not pending or (completed is not None and completed > track["oldest"]):
            put(stalled_payload(config, {**track, "revision": track["revision"] + 1}, topic, directory.name,
                                max(now, track["source_at"]), "resolved"))
            state.pop("open")
        elif not (console["active"] or topic.get("running")):
            failure = topic.get("failure") or {}
            current = {"count": len(pending), "oldest": pending[0],
                       "mode": "loop_guard" if console["loop_guard"] else "idle",
                       "failure": failure.get("reason") if (failure.get("at") or 0) >= pending[0] else None}
            changed = any(track.get(k) != v for k, v in current.items())
            if changed and now - track.get("published_at", 0) >= STALLED_REVISION_SECONDS:
                track = {**track, **current, "revision": track["revision"] + 1, "published_at": now}
                put(stalled_payload(config, track, topic, directory.name, now))
                state["open"] = track
    elif pending and not (console["active"] or topic.get("running")) and now - pending[0] >= minutes * 60:
        failure = topic.get("failure") or {}
        session = re.sub("[^A-Za-z0-9_-]", "-", directory.name)[:48]
        track = {"incident_id": f"topic-stalled-{session}-{pending[0]}", "operation_id": f"topic-stalled-{session}",
                 "revision": 1, "source_at": pending[0], "oldest": pending[0], "count": len(pending),
                 "mode": "loop_guard" if console["loop_guard"] else "idle",
                 "failure": failure.get("reason") if (failure.get("at") or 0) >= pending[0] else None,
                 "published_at": now}
        put(stalled_payload(config, track, topic, directory.name, now))
        state["open"] = track
    if published and write:
        write_json(directory / STALLED_STATE, state)
    return published


def consoles(root):
    """Console directories named after their Gateway session id."""
    return [d for d in sorted(Path(root).iterdir()) if d.is_dir() and d.name.isdigit()
            and (d / "settings.json").exists()]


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
    parser.add_argument("--gateway-db", help="Gateway store (default: db_path of RELEASE/gateway.toml)")
    parser.add_argument("--stalled-minutes", type=int, default=STALLED_MINUTES)
    parser.add_argument("--dry-run", action="store_true",
                        help="print the stalled-topic incidents; no publish, state write, drain or probe")
    args = parser.parse_args(argv)
    try:
        sys.path.insert(0, str(args.release))
        from dashboard.private_state import read_json as private_json
        config = private_json(Path(args.config))
        publish = publisher(args.release) if not args.dry_run else None
    except Exception:  # noqa: BLE001 - no credential-bearing text in logs
        print("loop-guard alerts: configuration unavailable", file=sys.stderr)
        return 1
    failed = 0
    if not args.dry_run:
        try:
            probe(args.root, args.release)
        except Exception:  # noqa: BLE001 - the probe never blocks the drain
            print("loop-guard alerts: decider probe could not run", file=sys.stderr)
        for spool in sorted(Path(args.root).glob(f"*/{SPOOL}")):
            try:
                drain_console(spool.parent, config, publish)
            except Exception:  # noqa: BLE001 - retried next run, state untouched
                failed += 1
    try:
        directories = consoles(args.root)
        snapshot = gateway_snapshot(gateway_db(args.release, args.gateway_db), [d.name for d in directories])
    except Exception:  # noqa: BLE001 - stalled state retained for the next run
        print("loop-guard alerts: Gateway store unreadable; stalled topics not evaluated", file=sys.stderr)
        return 1
    show = lambda cfg, value: print(json.dumps(value, sort_keys=True))  # noqa: E731
    for directory in directories:
        try:
            evaluate_stalled(directory, config, show if args.dry_run else publish,
                             snapshot.get(int(directory.name)), minutes=args.stalled_minutes,
                             write=not args.dry_run)
        except Exception:  # noqa: BLE001 - retried next run, state untouched
            failed += 1
    if failed:
        print(f"loop-guard alerts: {failed} console(s) not published; retained for the next run", file=sys.stderr)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
