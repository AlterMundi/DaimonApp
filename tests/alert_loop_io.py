#!/usr/bin/env python3
"""A real alert through the Gateway's own alert loop, with goal recovery off.

The built Gateway, the maintained adapter (scripts/goal_recovery_alerts.py) and
a loopback Alerts service that checks what it is given with the service's own
contract. The standing identity becomes invalid while it runs: one incident
arrives, and its end once the file is right. Twice: with a configuration file
as they are installed today ([goal_recovery.alerts]) and with [alerts].
No provider, no Telegram, no model.
"""
import http.server
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from dashboard.alerts_contract import validate  # noqa: E402

BOUND = {'producer_id': 'gateway-fixture', 'receiving_scope': 'fictional-human', 'resource_ref': 'fictional-gateway'}


def wait(what, condition, seconds=40):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        if condition():
            return
        time.sleep(0.1)
    raise AssertionError('Not in time: ' + what)


def qualify(binary, name, sections):
    taken = []

    class Alerts(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_PUT(self):
            value = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            validate(value, 'IncidentInput')
            assert self.headers['Authorization'] == 'Bearer fictional-local-token'
            taken.append(value)
            raw = json.dumps({'schema': 'daimon-alerts/v1', **{k: value[k] for k in ('producer_id', 'incident_id', 'revision')},
                              'accepted_at': int(time.time()), 'idempotent': False}).encode()
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

    service = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Alerts)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory() as raw:
        root = Path(raw)

        def private(path, text):
            path.write_text(text, encoding='utf-8')
            path.chmod(0o600)
            return path
        identity = private(root / 'identity.md', 'A daimon is a being.\n')
        token = private(root / 'token', 'fictional-local-token')
        adapter = private(root / 'alerts.json', json.dumps({'base_url': f'http://127.0.0.1:{service.server_port}', 'token_file': str(token), **BOUND}))
        command = [sys.executable, '-B', str(ROOT / 'scripts/goal_recovery_alerts.py'), '--config', str(adapter)]
        keys = f'command={json.dumps(command)}\nhuman_id=100\n' + ''.join(f'{k}="{v}"\n' for k, v in BOUND.items())
        config = private(root / 'gateway.toml', f'''db_path="{root / 'state.sqlite'}"
startup_admin_ids=[100]
[telegram]
enabled=false
[codex]
binary="/bin/false"
default_cwd="{root}"
shared_app_server=true
[session_control]
socket_path="{root / 'gateway.sock'}"
human_id=100
[interaction]
human_id=100
chat_id=100
topic_id=1
[identity_prompt]
being_ref="dm:being:v1:fixture"
file="{identity}"
''' + sections.replace('SERVICE', keys))
        gateway = root / 'daimon-gateway'
        gateway.symlink_to(Path(binary).resolve())
        with open(root / 'log', 'wb') as log:
            process = subprocess.Popen([str(gateway), str(config)], cwd=root, stdout=log, stderr=log,
                                       env={**os.environ, 'HOME': str(root), 'CODEX_HOME': str(root / 'codex-home'), 'RUST_LOG': 'info'})
            try:
                wait('the Gateway serves', (root / 'gateway.sock').exists)
                time.sleep(6)  # a whole pass with nothing wrong
                assert not taken, taken
                private(identity, '')
                wait('the incident arrives', lambda: taken)
                private(identity, 'A daimon is a being, still.\n')
                wait('its end arrives', lambda: len(taken) >= 2)
                time.sleep(6)
            except BaseException:
                print((root / 'log').read_text(errors='replace')[-6000:], file=sys.stderr)
                raise
            finally:
                process.send_signal(signal.SIGTERM)
                try:
                    process.wait(20)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
    service.shutdown()
    service.server_close()
    seen = [(v['phase'], v['revision'], v['processing_state']) for v in taken]
    assert seen == [('standing_identity', 1, 'open'), ('standing_identity', 2, 'resolved')], seen
    assert taken[0]['incident_id'] == taken[1]['incident_id']
    print(f'PASS {name}: one incident and its end through the Gateway\'s own alert loop, goal recovery off')


if __name__ == '__main__':
    qualify(sys.argv[1], 'an installed file', '[goal_recovery]\nenabled=false\ninterval_seconds=5\n[goal_recovery.alerts]\nSERVICE')
    qualify(sys.argv[1], 'its own section', '[goal_recovery]\nenabled=false\n[alerts]\ninterval_seconds=5\n[alerts.service]\nSERVICE')
