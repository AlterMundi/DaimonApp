"""Restart a collector without restarting or resubmitting its resident worker."""

import json
import os
from pathlib import Path
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest
from uuid import uuid4


BROKER = Path(__file__).resolve().parents[1] / "scripts" / "resident_worker.py"
BINDING = {"schema": "daimon-gateway.fixture-turn/v1", "inputId": "same-input",
           "sessionId": "same-session"}
NATIVE_FIXTURE = """
import json
import os
import sys
start, steer, resume = [None] * 3
start = json.loads(sys.stdin.readline())
assert start["type"] == "start"
identity = {k: start[k] for k in ("schema", "inputId", "sessionId")}
print(json.dumps({**identity, "type": "input_accepted", "pid": os.getpid()}), flush=True)
steer = json.loads(sys.stdin.readline())
assert steer["type"] == "steer" and steer["id"] == "same-correction"
print(json.dumps({**identity, "type": "steer_accepted", "id": steer["id"]}), flush=True)
goal = json.loads(sys.stdin.readline())
assert goal["type"] == "goal_clear" and goal["operationId"] == "same-control"
assert goal["condition"] == "The condition stays in the worker input."
print(json.dumps({**identity, "type": "goal_control_result", "operationId": goal["operationId"],
                  "phase": "applied", "nativeReceiptId": "same-receipt"}), flush=True)
resume = json.loads(sys.stdin.readline())
assert resume["type"] == "fixture_continue"
print(json.dumps({**identity, "type": "outcome", "text": "one final", "pid": os.getpid()}), flush=True)
"""


def wait_for(probe):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        result = probe()
        if result:
            return result
        time.sleep(0.02)
    raise AssertionError("the selected boundary did not arrive")


def collector(state, evidence):
    connecting = time.perf_counter_ns()
    with socket.socket(socket.AF_UNIX) as connection:
        connection.settimeout(10)
        connection.connect(str(state / "worker.sock"))
        wire = connection.makefile("rwb")
        assert json.loads(wire.readline()) == {"attached": True}
        attach_ns = time.perf_counter_ns() - connecting

        def send(command):
            wire.write(json.dumps(command).encode() + b"\n")
            wire.flush()

        def request(command):
            send(command)
            return json.loads(wire.readline())

        def frame(kind, seq, **extra):
            return {"operation": "input", "seq": seq, "frame": {**BINDING, "type": kind, **extra}}

        def next_event(cursor):
            def visible():
                result = request({"operation": "output", "after": cursor})
                return False if result == {"pending": True} else result
            return wait_for(visible)

        first = evidence / "first-cursor"
        correction = frame("steer", 2, id="same-correction", text="Not in the receipt view.")
        if not first.exists():
            assert request(frame("start", 1)) == {"status": "written"}
            accepted = next_event(0)
            pid = accepted["frame"].pop("pid")
            assert accepted["frame"] == {**BINDING, "type": "input_accepted"}
            first.write_text(json.dumps({"cursor": accepted["cursor"], "pid": pid}))
            # The operator restarts this collector before it consumes the reply.
            send(correction)
            send(frame("goal_clear", 3, operationId="same-control",
                       condition="The condition stays in the worker input."))
            signal.pause()
            raise AssertionError("the original collector was not restarted")

        resumed = json.loads(first.read_text())
        cursor = resumed["cursor"]
        status = request({"operation": "status"})
        assert status["protocol"] == "daimon.resident-worker/v1"
        assert status["binding"] == BINDING and not status["finished"], status
        assert status["lastOutput"] >= cursor, status
        assert request({"operation": "input_status", "seq": 2}) == {"status": "written"}
        assert request({"operation": "input_receipt", "after": 1}) == {
            "seq": 2, "status": "written", "receipt": {"type": "steer", "id": "same-correction"},
        }
        assert request({"operation": "input_receipt", "after": 2}) == {
            "seq": 3, "status": "written", "receipt": {"type": "goal_clear", "operationId": "same-control"},
        }
        assert request({"operation": "input_receipt", "after": 3}) == {"pending": True}
        assert request({"operation": "input_status", "seq": 4}) == {"status": "absent"}
        assert request(frame("steer", 2, id="different")) == {"error": "invalid_operation"}
        steer = next_event(cursor)
        assert steer["frame"] == {**BINDING, "type": "steer_accepted", "id": "same-correction"}
        clear = next_event(steer["cursor"])
        assert clear["frame"] == {**BINDING, "type": "goal_control_result", "operationId": "same-control",
                                  "phase": "applied", "nativeReceiptId": "same-receipt"}
        (evidence / "reattached").write_text(str(attach_ns))
        wait_for((evidence / "continue").exists)
        assert request(frame("fixture_continue", 4)) == {"status": "written"}
        final = next_event(clear["cursor"])
        assert final["frame"] == {**BINDING, "type": "outcome", "text": "one final",
                                  "pid": resumed["pid"]}
        assert next_event(final["cursor"]) == {"terminal": {"status": "exited", "code": 0}}
        assert request({"operation": "release", "after": final["cursor"]}) == {"released": True}
        (evidence / "final.json").write_text(json.dumps(final))


class ResidentWorkerTest(unittest.TestCase):
    @unittest.skipUnless(os.environ.get("RESIDENT_WORKER_TEST_SYSTEMD") == "1",
                         "explicit opt-in for transient user systemd services")
    def test_systemd_restarts_collector_only(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            state = root / "state"
            ident = uuid4().hex[:12]
            broker = f"resident-fixture-{ident}.service"
            client = f"collector-fixture-{ident}.service"
            native = root / "native.py"
            native.write_text(NATIVE_FIXTURE)
            for owned in (broker, client):
                self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", owned],
                                capture_output=True, timeout=6)

            def launch(unit, *args):
                subprocess.run(["systemd-run", "--user", "--collect", f"--unit={unit}",
                                "--property=Type=exec", "--property=TimeoutStopSec=3", *map(str, args)],
                               check=True, capture_output=True, timeout=6)

            def service_value(unit, key):
                return subprocess.check_output(
                    ["systemctl", "--user", "show", unit, f"--property={key}", "--value"],
                    text=True, timeout=5).strip()

            starting = time.perf_counter_ns()
            launch(broker, sys.executable, "-B", BROKER, "--state", state,
                   "--", sys.executable, "-B", native)
            wait_for((state / "worker.sock").is_socket)
            cold_ns = time.perf_counter_ns() - starting
            resident_pid = service_value(broker, "MainPID")
            launch(client, sys.executable, "-B", Path(__file__).resolve(), "collector", state, root)
            wait_for((root / "first-cursor").exists)

            def journal(sql):
                with sqlite3.connect((state / "journal.sqlite").as_uri() + "?mode=ro", uri=True) as db:
                    return db.execute(sql).fetchall()

            wait_for(lambda: journal("SELECT seq FROM input WHERE seq=3 AND status='written'"))
            self.assertNotEqual(service_value(broker, "ControlGroup"), service_value(client, "ControlGroup"))
            self.assertEqual(service_value(broker, "MainPID"), resident_pid)
            replacing = time.perf_counter_ns()
            subprocess.run(["systemctl", "--user", "restart", client], check=True, timeout=8)
            reattached = root / "reattached"
            warm_ns = wait_for(lambda: int(reattached.read_text() or "0") if reattached.exists() else 0)
            restart_ns = time.perf_counter_ns() - replacing
            self.assertEqual(service_value(broker, "MainPID"), resident_pid)
            (root / "continue").touch()
            wait_for((root / "final.json").exists)
            self.assertEqual(json.loads((root / "final.json").read_text())["cursor"], 4)
            self.assertEqual(journal("SELECT seq,status FROM input ORDER BY seq"),
                             [(1, "written"), (2, "written"), (3, "written"), (4, "written")])
            self.assertEqual(len(journal("SELECT seq FROM output")), 4)
            self.assertEqual(journal("SELECT status,code FROM terminal"), [("exited", 0)])
            if os.environ.get("RESIDENT_WORKER_TEST_TIMINGS") == "1":
                print(json.dumps({"synthetic_process_start_ms": cold_ns / 1e6,
                                  "warm_socket_attach_ms": warm_ns / 1e6,
                                  "collector_restart_ms": restart_ns / 1e6}))


class JournalRetention(unittest.TestCase):
    def test_cleanup_requires_a_settled_release_and_a_closed_socket(self):
        sys.path.insert(0, str(BROKER.parent))
        from resident_worker import SETTLED_JOURNAL_RETENTION, prune_settled_journals

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            expired, recent, unresolved, active = (root / uuid4().hex for _ in range(4))
            now = time.time()
            for attempt in (expired, recent, unresolved, active):
                attempt.mkdir()
                (attempt / "journal.sqlite").touch()
            for attempt in (expired, recent, active):
                marker = attempt / "released"
                marker.touch()
                when = now if attempt == recent else now - SETTLED_JOURNAL_RETENTION - 1
                os.utime(marker, (when, when))
            with socket.socket(socket.AF_UNIX) as listener:
                listener.bind(str(active / "worker.sock"))
                prune_settled_journals(root, now)
            self.assertEqual(set(root.iterdir()), {recent, unresolved, active})


    def test_worker_exit_without_outcome_keeps_a_private_bounded_reason(self):
        # 2026-12-05: Claude workers exited 1 before any native outcome while
        # their stderr was discarded, leaving the outage unexplained.
        fault = ("import json, sys\n"
                 "json.loads(sys.stdin.readline())\n"
                 "sys.stderr.write('x' * 70000)\n"
                 "sys.stderr.write(\"AttributeError: 'Console' object has no attribute 'socket'\\n\")\n"
                 "raise SystemExit(1)\n")
        with tempfile.TemporaryDirectory() as temporary:
            state = Path(temporary) / uuid4().hex
            broker = subprocess.Popen([sys.executable, "-B", str(BROKER), "--state", str(state), "--",
                                       sys.executable, "-B", "-c", fault])
            try:
                wait_for((state / "worker.sock").exists)
                with socket.socket(socket.AF_UNIX) as connection:
                    connection.settimeout(10)
                    connection.connect(str(state / "worker.sock"))
                    wire = connection.makefile("rwb")
                    self.assertEqual(json.loads(wire.readline()), {"attached": True})

                    def request(command):
                        wire.write(json.dumps(command).encode() + b"\n")
                        wire.flush()
                        return json.loads(wire.readline())
                    self.assertEqual(request({"operation": "input", "seq": 1,
                                              "frame": {**BINDING, "type": "start"}}), {"status": "written"})

                    def terminal():
                        result = request({"operation": "output", "after": 0})
                        return result if "terminal" in result else False
                    self.assertEqual(wait_for(terminal), {"terminal": {"status": "exited", "code": 1}})
                    tail_path = state / "stderr.tail"
                    wait_for(tail_path.exists)
                    tail = tail_path.read_bytes()
                    self.assertLessEqual(len(tail), 64 * 1024)
                    self.assertTrue(tail.endswith(b"no attribute 'socket'\n"))
                    self.assertEqual(os.stat(tail_path).st_mode & 0o777, 0o600)
                    self.assertEqual(request({"operation": "release", "after": 0}), {"released": True})
                self.assertEqual(broker.wait(timeout=10), 0)
            finally:
                if broker.poll() is None:
                    broker.kill()


if __name__ == "__main__":
    if sys.argv[1:2] == ["collector"]:
        collector(Path(sys.argv[2]), Path(sys.argv[3]))
    else:
        unittest.main()
