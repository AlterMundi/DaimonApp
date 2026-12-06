#!/usr/bin/env python3
"""A Gateway replacement cuts an installed ACP/MSP turn; Gateway continues it once.

The resident worker is killed while Gateway is stopped, so the successor finds
it exited without a native outcome. The original stays uncertain and is never
resent. Exactly one attributed continuation resumes the same native session
and produces one published answer.

Usage: rollout_cut_io.py PATH_TO_GATEWAY HARNESS PATH_TO_CLI
"""
import io
import json
import os
import pathlib
import signal
import sys
import time
from http.server import ThreadingHTTPServer
from threading import Event, Thread

from resident_portable_native_io import (
    ANSWER, ORIGINAL, GeminiCompletion, LocalCompletion, MuseCompletion, configure,
)
from warm_controller_io import Warm

RECOVERY = "[Gateway recovery"


def recording(handler):
    class Recorded(handler):
        def do_POST(self):
            body = self.rfile.read(int(self.headers["Content-Length"]))
            self.server.bodies.append(body.decode("utf-8", "replace"))
            self.rfile = io.BytesIO(body)
            super().do_POST()
    return Recorded


def children(pid):
    path = pathlib.Path(f"/proc/{pid}/task/{pid}/children")
    return [int(child) for child in path.read_text().split()] if path.exists() else []


def tree(pid):
    found = [pid]
    for child in children(pid):
        found += tree(child)
    return found


def qualify(binary, harness, native):
    journey = Warm(binary)
    handler = {"muse": MuseCompletion, "antigravity": GeminiCompletion}.get(harness, LocalCompletion)
    provider = ThreadingHTTPServer(("127.0.0.1", 0), recording(handler))
    provider.release, provider.entered = Event(), Event()
    provider.originals = provider.title_requests = provider.reminder_requests = 0
    provider.failure = None
    provider.bodies = []
    server = Thread(target=provider.serve_forever, daemon=True)
    server.start()
    try:
        journey.extra_env = {key: os.environ[key] for key in ("XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS")}
        journey.prepare()
        journey.stop()
        endpoint = f"http://127.0.0.1:{provider.server_port}"
        configure(journey, harness, native, endpoint if harness in {"muse", "antigravity"} else endpoint + "/v1")
        journey.start()
        journey.wait_control_socket(journey.socket)
        journey.admit(ORIGINAL, topic=7)
        assert provider.entered.wait(22), f"Provider did not receive the {harness} turn: {provider.failure}"
        active = "SELECT id,native_thread_id,resident_attempt,status FROM turns WHERE execution_harness=?"
        [(local, native_session, attempt, status)] = journey.row(active, (harness,))
        assert native_session and attempt and status == "running"
        broker = int(os.popen(
            f"systemctl --user show -p MainPID --value daimon-worker-{attempt.replace('-', '')}.service"
        ).read().strip())
        [adapter] = children(broker)
        # Cut: replace Gateway while the worker dies without a native outcome.
        journey.stop()
        for pid in reversed(tree(adapter)):
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        provider.release.set()
        time.sleep(1)
        provider.failure = None
        journey.start()
        journey.wait_control_socket(journey.socket)
        continuation = ("SELECT i.id,i.phase,json_extract(i.doc,'$.native_thread') FROM interaction_instructions i "
                        "JOIN interaction_sources s ON s.id=i.input_id WHERE s.channel='local-rollout-continuation'")
        try:
            journey.wait(lambda: provider.failure or journey.has(ANSWER, 7), seconds=60)
        except AssertionError:
            raise AssertionError((
                journey.row("SELECT i.id,i.phase,s.channel,json_extract(i.doc,'$.rollout_cut'),"
                            "json_extract(i.doc,'$.local_turn'),json_extract(i.doc,'$.native_input_accepted'),"
                            "json_extract(i.doc,'$.native_thread'),i.instance_id FROM interaction_instructions i "
                            "JOIN interaction_sources s ON s.id=i.input_id"),
                journey.row("SELECT id,status,execution_harness,resident_attempt FROM turns"),
                journey.row("SELECT id,busy FROM sessions"),
                provider.failure, len(provider.bodies)))
        assert provider.failure is None, provider.failure
        [(next_id, next_phase, next_thread)] = journey.row(continuation)
        assert next_thread == native_session, (next_thread, native_session)
        journey.wait(lambda: journey.row(continuation)[0][1] == "accepted", seconds=10)
        assert journey.row("SELECT phase,json_extract(doc,'$.rollout_cut.claim') FROM interaction_instructions "
                           "WHERE json_extract(doc,'$.local_turn')=?", (local,)) == [("uncertain", next_id)]
        assert journey.row("SELECT status FROM turns WHERE id=?", (local,))[0][0] != "running"
        assert journey.row("SELECT count(*) FROM interaction_results WHERE local_turn=?", (local,)) == [(0,)]
        # The original reached the provider once as a new input; every later root
        # request carries the attributed recovery note (the original is history).
        later = [body for body in provider.bodies if RECOVERY in body]
        fresh = [body for body in provider.bodies if ORIGINAL in body and RECOVERY not in body]
        assert later, "The continuation never reached the provider"
        assert len(fresh) - provider.title_requests <= 1, (len(fresh), provider.title_requests)
        time.sleep(3)
        assert len(journey.row(continuation)) == 1
        assert len([m for m, _ in journey.messages if ANSWER in m["text"]]) == 1
        print(f"PASS {harness}: cut turn continued once in native session {native_session}; "
              f"original not resent; uncertain original retained")
    finally:
        provider.release.set()
        journey.close()
        provider.shutdown()
        provider.server_close()
        server.join(timeout=5)


if __name__ == "__main__":
    binary, harness, native = sys.argv[1:]
    assert harness in {"qwen", "minimax", "muse", "antigravity"}
    qualify(str(pathlib.Path(binary).resolve()), harness, str(pathlib.Path(native).absolute()))
