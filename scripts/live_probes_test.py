#!/usr/bin/env python3
"""Tests of scripts/live_probes.py against local stand-ins (no network, no
Gateway, no model). python3 -B scripts/live_probes_test.py -v"""
import contextlib
import http.server
import io
import json
import pathlib
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import live_probes  # noqa: E402


@contextlib.contextmanager
def serve(routes):
    """A loopback server answering GET path -> (status, body)."""
    class H(http.server.BaseHTTPRequestHandler):
        def do_GET(self):  # noqa: N802
            status, body = routes.get(self.path, (404, {'error': 'not found'}))
            data = body if isinstance(body, str) else json.dumps(body)
            self.send_response(status)
            self.end_headers()
            self.wfile.write(data.encode())

        def log_message(self, *_):
            pass
    s = http.server.ThreadingHTTPServer(('127.0.0.1', 0), H)
    threading.Thread(target=s.serve_forever, daemon=True).start()
    try:
        yield f'127.0.0.1:{s.server_address[1]}'
    finally:
        s.shutdown()
        s.server_close()


def script(tmp, output):
    """An executable that prints OUTPUT, standing in for the Gateway or the reaper."""
    p = pathlib.Path(tmp) / f'stand-in-{time.monotonic_ns()}'
    p.write_text(f'#!{sys.executable}\nprint({json.dumps(json.dumps(output))})\n')
    p.chmod(0o755)
    return str(p)


def results(config):
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        failed = live_probes.run(config)
    return failed, {r['probe']: r for r in map(json.loads, out.getvalue().splitlines())}


class Probes(unittest.TestCase):
    def test_nothing_configured_is_not_a_failure(self):
        failed, rows = results({})
        self.assertFalse(failed)
        self.assertEqual({r['state'] for r in rows.values()}, {'not_configured'})
        self.assertEqual(set(rows), set(live_probes.PROBES))

    def test_entry_health(self):
        good = {'ok': True, 'standing_identity': 'valid', 'mcp_servers': {'servers': [{'name': 'hmk', 'state': 'configured'}]}}
        bad = {**good, 'mcp_servers': {'servers': [{'name': 'hmk', 'state': 'left_out'}]}}
        for body, ok in ((good, True), (bad, False), ({**good, 'standing_identity': 'last_valid'}, False)):
            with serve({'/v1/health': (200, body)}) as at:
                failed, rows = results({'entry_health': {'status': at}})
            self.assertEqual(rows['entry_health']['state'], 'ok' if ok else 'failed', rows)
            self.assertEqual(failed, not ok)

    def test_a_service_that_does_not_answer_fails(self):
        failed, rows = results({'entry_health': {'status': '127.0.0.1:9'}})
        self.assertTrue(failed)
        self.assertEqual(rows['entry_health']['state'], 'failed')

    def test_alerts_delivery(self):
        now = int(time.time())
        with tempfile.TemporaryDirectory() as tmp:
            token = pathlib.Path(tmp) / 'token'
            token.write_text('t\n')
            for created, state, ok in ((now - 60, 'healthy', True), (now - 3600, 'healthy', False), (now, 'degraded', False)):
                routes = {'/v1/status': (200, {'state': state}),
                          '/v1/deliveries?state=pending&limit=100': (200, {'items': [{'delivery_id': 'd1', 'created_at': created}]}),
                          '/v1/deliveries?state=uncertain&limit=100': (200, {'items': []})}
                with serve(routes) as at:
                    _, rows = results({'alerts_delivery': {'url': f'http://{at}', 'token_file': str(token)}})
                self.assertEqual(rows['alerts_delivery']['state'], 'ok' if ok else 'failed', rows)

    def test_heartbeat_mailbox(self):
        with tempfile.TemporaryDirectory() as tmp:
            for status, ok in (({'heartbeat_health': {'state': 'healthy', 'broken_lanes': []}}, True),
                               ({'heartbeat_health': {'state': 'degraded', 'broken_lanes': ['messaging']}}, False),
                               ({'heartbeat_health': {'state': 'healthy'}, 'producer': {'inbox_source_matches_configuration': False}}, False)):
                gw = script(tmp, {'ok': True, 'result': status})
                _, rows = results({'heartbeat_mailbox': {'gateway': gw, 'profile': 'g.toml'}})
                self.assertEqual(rows['heartbeat_mailbox']['state'], 'ok' if ok else 'failed', rows)
            refused = script(tmp, {'ok': False, 'error': 'not the owner'})
            _, rows = results({'heartbeat_mailbox': {'gateway': refused, 'profile': 'g.toml'}})
            self.assertIn('not the owner', rows['heartbeat_mailbox']['detail'])

    def test_reaper_health(self):
        now, hour = int(time.time() * 1000), 3_600_000
        lease = {'unit': 'u.service', 'owner': '-100:8', 'expires_at': now - 30 * hour}
        runs = 'ActiveState=active\nDocumentation=file:{}\n'
        for record, says, ok, listed in (
                (json.dumps(lease), runs, True, 'u.service of -100:8, 30 h over'),
                (json.dumps(lease), runs.replace('=active', '=inactive'), True, 'expired=[]'),
                (json.dumps(lease), 'ActiveState=active\nDocumentation=\n', True, 'expired=[]'),
                (json.dumps({**lease, 'expires_at': now + hour}), runs, True, 'expired=[]'), ('{', runs, False, 'a.json')):
            with tempfile.TemporaryDirectory() as tmp, mock.patch.object(
                    live_probes.subprocess, 'run', return_value=mock.Mock(returncode=0, stdout=says.format(f'{tmp}/a.json'))):
                (pathlib.Path(tmp) / 'a.json').write_text(record)
                _, rows = results({'reaper_health': {'dir': tmp}})
                self.assertEqual(rows['reaper_health']['state'], 'ok' if ok else 'failed', rows)
                self.assertIn(listed, rows['reaper_health']['detail'])

    def test_signin_reachability(self):
        with serve({'/': (200, '<title>Sign in</title>')}) as at:
            _, ok = results({'signin_reachability': {'url': f'http://{at}/', 'markers': ['Sign in']}})
            _, missing = results({'signin_reachability': {'url': f'http://{at}/', 'markers': ['Sign in', 'passkey']}})
        self.assertEqual(ok['signin_reachability']['state'], 'ok')
        self.assertEqual(missing['signin_reachability']['state'], 'failed')


if __name__ == '__main__':
    unittest.main()
