#!/usr/bin/env python3
"""old_engine_close.py on a synthetic installation: no real console, no model."""
import contextlib
import fcntl
import io
import json
import os
import pathlib
import sqlite3
import stat
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import old_engine_close as tool  # noqa: E402

# `codex app-server proxy`: a WebSocket that keeps the goals in a file.
CODEX = r'''#!/usr/bin/env python3
import base64, hashlib, json, pathlib, sys
goals = pathlib.Path(__file__).with_name('goals.json')
r, w, key = sys.stdin.buffer, sys.stdout.buffer, b''
while (line := r.readline()) not in (b'\r\n', b''):
    if line.lower().startswith(b'sec-websocket-key:'): key = line.split(b':', 1)[1].strip()
accept = base64.b64encode(hashlib.sha1(key + b'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest())
w.write(b'HTTP/1.1 101 Switching Protocols\r\nSec-WebSocket-Accept: ' + accept + b'\r\n\r\n'); w.flush()
def send(value):
    raw = json.dumps(value).encode(); w.write(b'\x81\x7e' + len(raw).to_bytes(2, 'big') + raw); w.flush()
while len(head := r.read(2)) == 2:
    size = head[1] & 127
    if size == 126: size = int.from_bytes(r.read(2), 'big')
    mask = r.read(4); m = json.loads(bytes(c ^ mask[i % 4] for i, c in enumerate(r.read(size))))
    held, p = json.loads(goals.read_text()), m.get('params', {})
    if m['method'] == 'thread/goal/set':
        held[p['threadId']] = p['status']; goals.write_text(json.dumps(held))
    if 'id' in m:
        send({'method': 'a/notification', 'params': {}})
        send({'id': m['id'], 'result': {'goal': {'status': held.get(p.get('threadId'))}}})
'''


class Host:
    def __init__(self, root):
        self.root, self.live, self.busy = root, [], set()

    def units(self):
        return list(self.live)

    def state(self, number):
        return self.root / number

    def idle(self, number, native):
        return number not in self.busy

    def stop(self, number):
        self.live.remove(number)
        return True


class Close(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = root = pathlib.Path(self.tmp.name)
        self.host = Host(root / 'consoles')
        codex = root / 'codex'
        codex.write_text(CODEX)
        codex.chmod(0o700)
        (root / 'goals.json').write_text(json.dumps({'native-9': 'active'}))
        with contextlib.closing(sqlite3.connect(root / 'goals_1.sqlite')) as db:
            db.executescript("CREATE TABLE thread_goals(thread_id,status);"
                             "INSERT INTO thread_goals VALUES('native-9','active'),('native-1','paused'),('foreign','active');")
        with contextlib.closing(sqlite3.connect(root / 'state.sqlite')) as db:
            db.execute('CREATE TABLE sessions(id,chat_id,thread_id,codex_thread_id,busy)')
            db.executemany('INSERT INTO sessions VALUES(?,100,?,?,0)', [(n, n, f'native-{n}') for n in range(1, 10)])
            db.execute('CREATE TABLE gateway_goals(status)')
            db.commit()
        with contextlib.closing(sqlite3.connect(root / 'flag.sqlite')) as db:
            db.executescript("CREATE TABLE owners(conversation,engine); INSERT INTO owners VALUES('100:2','new');")
        for number in ('1', '2', '3', '4', 'probe'):
            state = root / 'consoles' / number
            state.mkdir(parents=True)
            session = f'claude-{number}'
            rows = [{'type': 'user', 'sessionId': session}]
            if number == '3':
                rows.append({'type': 'attachment', 'sessionId': session, 'attachment':
                             {'type': 'goal_status', 'met': False, 'sentinel': True, 'condition': 'PRIVATE objective'}})
            transcript = root / f'{session}.jsonl'
            transcript.write_text(''.join(json.dumps(r) + '\n' for r in rows))
            (root / session / 'subagents').mkdir(parents=True)
            (state / 'native-session').write_text(session)
            (state / 'transcript-path').write_text(str(transcript))
            self.host.live.append(number)
        self.profile(True)

    def profile(self, off):
        (self.root / 'gateway.toml').write_text(
            f'db_path="state.sqlite"\n[codex]\nbinary="{self.root}/codex"\nshared_app_server=true\n'
            f'[engine_flag]\nstore="{self.root}/flag.sqlite"\nold_engine_off={str(off).lower()}\n')

    def run_tool(self, *args):
        out = io.StringIO()
        with mock.patch.dict(os.environ, CODEX_HOME=str(self.root)), contextlib.redirect_stdout(out):
            code = tool.main([args[0], str(self.root / 'gateway.toml'), *args[1:]], self.host)
        return code, json.loads(out.getvalue())

    def close(self, consoles, goals):
        return self.run_tool('close', '--consoles', str(consoles), '--goals', str(goals),
                             '--record', str(self.root / 'record.json'))

    def test_the_dry_run_counts_and_changes_nothing(self):
        (self.root / 'consoles/4/turn-active').write_text('')
        before = sorted((p, p.stat().st_mtime_ns) for p in self.root.rglob('*'))
        code, got = self.run_tool('count')
        self.assertEqual(code, 0)
        self.assertEqual(got['consoles'], {'live': 4, 'of_moved_conversations': 1, 'leftover': 1,
                                           'not_at_rest': {'turn_unsettled': 1}})
        self.assertEqual(got['claude_goals'], {'none': 3, 'active': 1})
        self.assertEqual(got['to_close'], {'consoles': 3, 'goals': 1})
        self.assertNotIn('PRIVATE', json.dumps(got))
        self.assertEqual(before, sorted((p, p.stat().st_mtime_ns) for p in self.root.rglob('*')))
        self.assertEqual(len(self.host.live), 5)

    def test_it_closes_what_was_counted_and_keeps_a_record_without_text(self):
        self.host.busy.add('4')
        code, got = self.close(3, 1)
        self.assertEqual((code, got['consoles_closed'], got['goals_paused'], got['goals_unconfirmed']), (0, 3, 1, 0), got)
        self.assertEqual(self.host.live, ['4', 'probe'])
        self.assertEqual(json.loads((self.root / 'goals.json').read_text()), {'native-9': 'paused'})
        record = self.root / 'record.json'
        self.assertEqual(stat.S_IMODE(record.stat().st_mode), 0o600)
        kept = json.loads(record.read_text())
        self.assertEqual({c['session']: c['goal'] for c in kept['consoles']}, {'1': 'none', '2': 'none', '3': 'active'})
        self.assertNotIn('PRIVATE', record.read_text())

    def test_it_refuses_with_nothing_touched(self):
        self.profile(False)
        self.assertIn('old_engine_off', self.close(4, 1)[1]['error'])
        self.profile(True)
        self.assertIn('count again', self.close(3, 1)[1]['error'])
        with contextlib.closing(sqlite3.connect(self.root / 'state.sqlite')) as db:
            db.execute('UPDATE sessions SET busy=1 WHERE id=5')
            db.commit()
        self.assertIn('busy', self.close(4, 1)[1]['error'])
        self.assertEqual(len(self.host.live), 5)
        self.assertFalse((self.root / 'record.json').exists())
        self.assertEqual(json.loads((self.root / 'goals.json').read_text()), {'native-9': 'active'})

    def test_a_console_a_worker_took_meanwhile_is_left(self):
        with open(self.root / 'consoles/1/writer.lock', 'a') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            code, got = self.close(4, 1)
        self.assertEqual((code, got['consoles_closed'], got['consoles_left']), (0, 3, 1))
        self.assertIn('1', self.host.live)


if __name__ == '__main__':
    unittest.main()
