#!/usr/bin/env python3
"""Restart a disposable Gateway while systemd and TeleDaimon retain their sockets."""
import importlib.util
import json
import os
import re
import socket
import sqlite3
import subprocess
import sys
import time
import urllib.request
import uuid
from pathlib import Path

from topic_projection_io import Projected


def observe_alerts(journey):
    binary = os.environ["RESIDENT_ALERTS_TEST_BINARY"]
    source = Path(os.environ["RESIDENT_ALERTS_TEST_SOURCE"])
    spec = importlib.util.spec_from_file_location("alerts_fixture", source / "scripts/fixture_server.py")
    fixture = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(fixture)
    root = journey.root / "alerts"
    root.mkdir(mode=0o700)
    config, credentials = fixture.configuration(root)
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    address = f"http://127.0.0.1:{port}"
    config["listen"] = f"127.0.0.1:{port}"
    config_path = root / "config.json"
    config_path.write_text(json.dumps(config))
    process = subprocess.Popen([binary, "serve", str(config_path)], stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL)
    incident = json.loads((source / "fixtures/open.json").read_text())
    incident.update(source_at=int(time.time()), updated_at=int(time.time()))
    incident_path = f"/v1/incidents/{incident['producer_id']}/{incident['incident_id']}"

    def request(path, *, actor="receiver", data=None, method="GET"):
        req = urllib.request.Request(address + path, data=data, method=method, headers={
            "Authorization": "Bearer " + credentials[actor], "Content-Type": "application/json",
        })
        with urllib.request.urlopen(req, timeout=2) as response:
            return json.load(response)

    def snapshot():
        assert process.poll() is None
        status = request("/v1/status")
        assert status["schema"] == "daimon-alerts/v1"
        return request(incident_path), request("/v1/deliveries")

    def ready():
        try:
            return request("/v1/status").get("schema") == "daimon-alerts/v1"
        except OSError:
            return False

    try:
        journey.wait(ready, seconds=10)
        payload = json.dumps(incident).encode()
        assert not request(incident_path, actor="producer", data=payload, method="PUT")["idempotent"]
        first = snapshot()
        assert first[1]["items"], "fixture incident must have a retained delivery"
    except BaseException:
        process.terminate()
        process.wait(timeout=5)
        raise
    return process, snapshot, first


def qualify(binary):
    journey = Projected(str(Path(binary).resolve()))
    unit = 'daimon-owner-socket-test-' + uuid.uuid4().hex
    service, listener = unit + '.service', unit + '.socket'
    gate = journey.root / 'allow-start'
    pre_start = journey.root / 'wait_for_test_release.py'
    pre_start.write_text(
        'import sys, time\nfrom pathlib import Path\n'
        'end = time.monotonic() + 25\n'
        'while not Path(sys.argv[1]).exists():\n'
        '    if time.monotonic() >= end: raise SystemExit(9)\n'
        '    time.sleep(0.02)\n'
    )
    gate.touch()

    def systemctl(*args, **kwargs):
        return subprocess.run(['systemctl', '--user', *args], text=True, capture_output=True,
                              timeout=15, **kwargs)

    def property_of(unit_name, key):
        return systemctl('show', unit_name, '--property', key, '--value', check=True).stdout.strip()

    def request():
        client = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        client.settimeout(10)
        try:
            client.connect(str(journey.socket))
            client.sendall(b'{"command":"topics list 1"}\n')
        except BaseException:
            client.close()
            raise
        return client

    adapter_config = journey.config.read_text().replace(
        '[telegram]\n', '[telegram]\nexternal_polling=true\nexternal_bot_id=123\n')
    journey.adapter_config = journey.root / 'adapter.toml'
    journey.adapter_config.write_text(adapter_config)
    journey.adapter_config.chmod(0o600)
    gateway_config = re.sub(r'^(?:bot_token(?:_env|_file)?|api_base)=.*\n', '', adapter_config, flags=re.M)
    journey.config.write_text(gateway_config.replace(
        '[telegram]\n', '[telegram]\napi_base="http://127.0.0.1:1"\n'))

    alerts = None
    legacy = os.environ.get("RESIDENT_BOOTSTRAP_TEST_PREDECESSOR")
    try:
        if os.environ.get("RESIDENT_ALERTS_TEST_BINARY"):
            alerts = observe_alerts(journey)
        if legacy:
            successor, journey.binary = journey.binary, legacy
            journey.start()
            journey.wait_control_socket(journey.socket)
            journey.binary = successor
            journey.start_adapter()
            journey.admit("Establish a fixture topic.", topic=7)
            journey.wait(lambda: journey.has("Initial goal turn delivered.", 7))
            journey.idle()
            before_adapter = journey.adapter.pid
            before_projection = journey.socket.with_name(journey.socket.name + ".projection").stat().st_ino
            legacy_inode = journey.socket.lstat().st_ino
            # For the one-time conversion, receipt writes are fenced between
            # the last idle read and the exit of the legacy collector.
            with sqlite3.connect(journey.root / 'state.sqlite', timeout=3, isolation_level=None) as guard:
                guard.execute("BEGIN IMMEDIATE")
                assert guard.execute("SELECT count(*) FROM turns WHERE status='running'").fetchone() == (0,)
                [(holder,)] = guard.execute("SELECT instance_id FROM app_instance_lock WHERE key='main'").fetchall()
                old_gateway = journey.process
                super(Projected, journey).stop()
                assert old_gateway.poll() is not None
                assert guard.execute("DELETE FROM app_instance_lock WHERE key='main' AND instance_id=?",
                                     (holder,)).rowcount == 1
                guard.commit()
            if journey.socket.exists():
                assert journey.socket.is_socket() and journey.socket.lstat().st_ino == legacy_inode
                journey.socket.unlink()
        gateway_log = journey.root / "systemd-gateway.log"
        start = subprocess.run([
            'systemd-run', '--user', '--unit=' + unit, '--collect',
            '--working-directory=' + str(journey.root),
            '--setenv=HOME=' + str(journey.root),
            '--setenv=CODEX_HOME=' + str(journey.root / 'codex-home'),
            '--property=StandardError=append:' + str(gateway_log),
            '--property=ExecStartPre=/usr/bin/python3 ' + str(pre_start) + ' ' + str(gate),
            '--socket-property=ListenStream=' + str(journey.socket),
            '--socket-property=SocketMode=0600',
            '--socket-property=FileDescriptorName=daimon-owner',
            '--socket-property=RemoveOnStop=yes',
            journey.binary, str(journey.config),
        ], capture_output=True, text=True, timeout=15)
        assert start.returncode == 0, start.stderr
        assert property_of(listener, 'ActiveState') == 'active'
        with request() as client, client.makefile('rb') as reply:
            assert json.load(reply)['ok']
        first_pid = int(property_of(service, 'MainPID'))
        assert first_pid > 0
        if legacy:
            assert journey.adapter.pid == before_adapter and journey.adapter.poll() is None
            assert journey.socket.with_name(journey.socket.name + ".projection").stat().st_ino == before_projection
            print("PASS the guarded legacy conversion retained TeleDaimon and activated the owner socket")
        else:
            journey.start_adapter()
            journey.admit('Establish a fixture topic.', topic=7)
            journey.wait(lambda: journey.has('Initial goal turn delivered.', 7))
            journey.idle()
        owner_inode = journey.socket.stat().st_ino
        projection = journey.socket.with_name(journey.socket.name + '.projection')
        projection_inode = projection.stat().st_ino
        adapter_pid = journey.adapter.pid

        gate.unlink()
        systemctl('restart', '--no-block', service, check=True)
        journey.wait(lambda: property_of(service, 'SubState') == 'start-pre')
        assert int(property_of(service, 'MainPID')) == 0
        assert property_of(listener, 'ActiveState') == 'active'
        assert journey.socket.stat().st_ino == owner_inode
        with request() as client, client.makefile('rb') as reply:
            update = journey.admit('/status@FixtureBot', topic=7)
            gate.touch()
            assert json.load(reply)['ok']
        second_pid = int(property_of(service, 'MainPID'))
        assert second_pid > 0 and second_pid != first_pid
        journey.wait(lambda: journey.row(
            'SELECT status FROM incoming_updates WHERE update_id=?', (update,),
        ) == [('handled',)])
        assert journey.adapter.pid == adapter_pid and journey.adapter.poll() is None
        assert journey.socket.stat().st_ino == owner_inode
        assert projection.stat().st_ino == projection_inode
        assert journey.row('SELECT count(*) FROM turns') == [(1,)]
        if alerts is not None:
            _, alerts_snapshot, previous_alerts = alerts
            assert alerts_snapshot() == previous_alerts
            print("PASS the same Alerts runtime returned one incident and the same retained delivery after restart")
        print('PASS systemd retained the owner socket and queued a request across a Gateway restart')
        print('PASS the same TeleDaimon process and projection socket handled the Telegram update')
    except Exception:
        journal = subprocess.run(['journalctl', '--user', '-u', service, '-n', '20', '--no-pager'],
                                 capture_output=True, text=True, timeout=10)
        print(journal.stdout.replace('synthetic-question-token', '[redacted]'), file=sys.stderr)
        gateway_log = journey.root / "systemd-gateway.log"
        if gateway_log.exists():
            print(gateway_log.read_text()[-2000:].replace('synthetic-question-token', '[redacted]'), file=sys.stderr)
        raise
    finally:
        if alerts is not None:
            alerts[0].terminate()
            alerts[0].wait(timeout=5)
        try:
            journey.stop_adapter()
        finally:
            try:
                systemctl('stop', listener, service)
            finally:
                journey.close()


if __name__ == '__main__':
    qualify(sys.argv[1])
