#!/usr/bin/env python3
"""deploy-topic.sh stops a Topic on the systemd of this user: in units of its own, with names of its own, gone at the end. With no user manager it fails.

The entry here is a stand-in with what the gate reads of one: its store, its two addresses, an adapter and a harness below it. It begins a work when it
is asked by a file, writes it in its store before anything else, and writes `ended` two seconds later: a work that began and has no `ended` was cut.
The transcripts are asked by a program of the test, which asks the entry for that work at the look that each case says: so it comes between that look and
what follows it."""
import contextlib
import json
import os
import pathlib
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest

HERE = pathlib.Path(__file__).resolve().parent
os.environ.setdefault('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}')
UNITS = pathlib.Path(os.environ['XDG_RUNTIME_DIR']) / 'systemd/user'
ENTRY = r'''
import http.server, json, os, pathlib, socketserver, sqlite3, subprocess, sys, threading, time
at = pathlib.Path(sys.argv[1]).parent
WORKS = {'turn': ('turn', {'state': 'running'}, {'state': 'finished'}), 'continuation': ('turn', {'state': 'preparing'}, {'state': 'finished'}),
         'send': ('delivery', {'state': 'sending', 'since': 1}, {'state': 'published'})}
def keep(kind, id, state):
    with sqlite3.connect(at / 'core/core.sqlite') as db:
        db.execute('INSERT OR REPLACE INTO docs VALUES (?, ?, ?)', (kind, id, json.dumps({'id': id, 'state': state})))
def look():
    with sqlite3.connect(at / 'core/core.sqlite') as db:
        of = lambda kind: [json.loads(b) for (b,) in db.execute('SELECT body FROM docs WHERE kind = ?', (kind,))]
        return {'turns': [{**t, **t['state']} for t in of('turn')], 'deliveries': of('delivery'),
                'conversations': [{'id': 'c', 'harness': 'reference', 'native_session': 'a-native-session', 'session_state': 'open'}]}
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps(look() if 'observe' in self.path else {'processes': []}).encode()
        self.send_response(200); self.send_header('Content-Length', str(len(body))); self.end_headers(); self.wfile.write(body)
    def log_message(self, *a): pass
class Server(socketserver.ThreadingMixIn, http.server.HTTPServer): allow_reuse_address = True
server = Server(('127.0.0.1', int(json.loads(pathlib.Path(sys.argv[1]).read_text())['status'].split(':')[1])), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
adapter = None if (at / 'no-adapter').exists() else subprocess.Popen([str(at / 'bin/daimon-test-adapter'), str(at)], stdin=subprocess.PIPE)
(at / 'up').write_text(str(os.getpid()))
while True:
    time.sleep(0.005)
    if (at / 'begin').exists():
        kind, first, last = WORKS[(at / 'begin').read_text()]
        (at / 'begin').unlink()
        keep(kind, 'w', first); (at / 'begun').touch()
        time.sleep(2)
        with open(at / 'ended', 'a') as out: out.write('once ')
        keep(kind, 'w', last)
'''
# It ends when its entry is gone, and says so; its harness goes with it.
ADAPTER = '''import pathlib, subprocess, sys
harness = subprocess.Popen([sys.executable, '-c', 'import sys; sys.stdin.read()', 'app-server'], stdin=subprocess.PIPE)
sys.stdin.read()
harness.stdin.close(); harness.wait()
(pathlib.Path(sys.argv[1]) / 'adapter-ended').touch()
'''
LOOKS = r'''
import pathlib, sys, time
at = pathlib.Path(%r)
with open(at / 'looks', 'a') as out: out.write('x')
look, want = (at / 'looks').stat().st_size, (at / 'asks').read_text().split() if (at / 'asks').exists() else None
if want and look == int(want[0]):
    (at / 'begin.new').write_text(want[1]); (at / 'begin.new').rename(at / 'begin')
    for _ in range(100):
        if (at / 'begun').exists(): break
        time.sleep(0.01)
print(0)
'''


def ctl(*args):
    return subprocess.run(['systemctl', '--user', *args], capture_output=True, text=True, timeout=60).stdout.strip()


def until(what, seconds=20):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if found := what():
            return found
        time.sleep(0.05)
    raise AssertionError('it did not come')


class Case(unittest.TestCase):
    def setUp(self):
        held = tempfile.TemporaryDirectory(prefix='quiet-')
        self.addCleanup(held.cleanup)
        self.home = pathlib.Path(held.name)
        self.name = f'quiet{os.getpid()}'
        self.unit, self.relay = f'daimon-{self.name}', f'daimon-{self.name}-relay'
        self.at = self.home / f'.local/state/{self.unit}'
        for d in ('core', 'bin'):
            (self.at / d).mkdir(parents=True)
        (self.home / 'releases').mkdir()
        (self.at / 'entry.json').write_text(json.dumps({'status': f'127.0.0.1:{20000 + os.getpid() % 10000}', 'conversation': {'id': 'c'}}))
        (self.at / 'bin/daimon-entry').write_text(ENTRY)
        (self.at / 'looks.py').write_text(LOOKS % str(self.at))
        (self.at / 'bin/daimon-test-adapter').write_text(f'#!{sys.executable}\n{ADAPTER}')
        (self.at / 'bin/daimon-test-adapter').chmod(0o755)
        with contextlib.closing(sqlite3.connect(self.at / 'core/core.sqlite')) as db, db:
            db.execute('PRAGMA journal_mode=WAL')
            db.execute('CREATE TABLE docs (kind TEXT, id TEXT, body TEXT, PRIMARY KEY (kind, id))')
            db.execute("INSERT INTO docs VALUES ('conversation', 'c', ?)", (json.dumps({'id': 'c', 'harness': 'reference', 'session': 's'}),))
            db.execute("INSERT INTO docs VALUES ('session', 's', ?)", (json.dumps({'id': 's', 'native_session': 'a-native-session'}),))
        UNITS.mkdir(parents=True, exist_ok=True)
        for unit, command in ((self.unit, f'{sys.executable} {self.at}/bin/daimon-entry {self.at}/entry.json'), (self.relay, '/bin/sleep 1000')):
            path = UNITS / f'{unit}.service'
            path.write_text(f'[Service]\nExecStart={command}\nRestart=on-failure\nKillMode=process\n')
            self.addCleanup(path.unlink)
        self.addCleanup(self.gone)
        ctl('daemon-reload')
        self.start()

    def start(self):
        (self.at / 'up').unlink(missing_ok=True)
        ctl('start', self.relay, self.unit)
        until((self.at / 'up').exists)
        time.sleep(0.5)

    def gone(self):
        ctl('thaw', self.unit)
        ctl('stop', self.unit, self.relay)
        ctl('reset-failed', self.unit, self.relay)

    def pids(self):
        return [ctl('show', '-p', 'MainPID', '--value', u) for u in (self.unit, self.relay)]

    def env(self):
        return {**os.environ, 'HOME': str(self.home), 'DAIMON_CORE_RELEASES': str(self.home / 'releases'), 'DAIMON_TOPIC_UNFINISHED': str(self.at / 'looks.py')}

    def deploy(self, what):
        done = subprocess.run(['/bin/bash', str(HERE / 'deploy-topic.sh'), what, self.name], capture_output=True, text=True, env=self.env(), timeout=120)
        return done.returncode, done.stdout + done.stderr

    def doc(self, kind, body):
        with contextlib.closing(sqlite3.connect(self.at / 'core/core.sqlite')) as db, db:
            db.execute('INSERT OR REPLACE INTO docs VALUES (?, ?, ?)', (kind, 'w', json.dumps(body)))

    def down(self):
        self.assertEqual(self.pids(), ['0', '0'])
        until((self.at / 'adapter-ended').exists)  # it was thawed: it saw that its entry is gone

    def test_one_at_rest_is_closed_and_starts_again(self):
        code, said = self.deploy('--close')
        self.assertEqual(code, 0, said)
        self.down()
        self.start()
        self.assertNotIn('0', self.pids())

    def test_what_begins_after_a_look_is_not_cut(self):
        for work in ('turn', 'send', 'continuation'):
            for look in (2, 3):  # after the last one of a Topic that runs; after the one before it is frozen
                with self.subTest(work=work, after=look):
                    for name in ('looks', 'begun', 'ended'):
                        (self.at / name).unlink(missing_ok=True)
                    with contextlib.closing(sqlite3.connect(self.at / 'core/core.sqlite')) as db, db:
                        db.execute("DELETE FROM docs WHERE id = 'w'")
                    if '0' in self.pids():
                        self.start()
                    before = self.pids()
                    (self.at / 'asks').write_text(f'{look} {work}')
                    code, said = self.deploy('--close')
                    self.assertTrue((self.at / 'begun').exists(), said)
                    self.assertEqual((code, self.pids()), (3, before), said)
                    self.assertEqual(until(lambda: (self.at / 'ended').exists() and (self.at / 'ended').read_text()), 'once ')
                    time.sleep(0.3)

    def test_nothing_begins_after_the_last_look(self):
        (self.at / 'asks').write_text('4 turn')
        code, said = self.deploy('--close')
        self.assertEqual((code, (self.at / 'begun').exists(), (self.at / 'begin').exists()), (0, False, True), said)
        self.down()

    def test_it_is_thawed_whoever_is_killed(self):
        (self.at / 'looks.py').write_text(f'import pathlib, time\nif "frozen 1" in pathlib.Path("/sys/fs/cgroup{ctl("show", "-p", "ControlGroup", "--value", self.unit)}/cgroup.events").read_text():\n'
                                          f'    pathlib.Path({str(self.at / "held")!r}).touch()\n    time.sleep(60)\nprint(0)\n')
        before = self.pids()
        for who in ('its unit', 'who asked'):
            with self.subTest(killed=who):
                (self.at / 'held').unlink(missing_ok=True)
                p = subprocess.Popen(['/bin/bash', str(HERE / 'deploy-topic.sh'), '--close', self.name], env=self.env(), stdout=subprocess.DEVNULL, start_new_session=True)
                until((self.at / 'held').exists)
                self.assertEqual(ctl('show', '-p', 'FreezerState', '--value', self.unit), 'frozen')
                if who == 'who asked':
                    os.killpg(p.pid, signal.SIGKILL)
                ctl('kill', '--kill-whom=main', '--signal=KILL', f'closing-{self.unit}')
                p.wait(timeout=30)
                until(lambda: ctl('show', '-p', 'FreezerState', '--value', self.unit) == 'running')
                self.assertEqual(self.pids(), before)
        (self.at / 'looks.py').write_text('print(0)\n')
        self.assertEqual(self.deploy('--close')[0], 0)
        self.down()

    def test_the_way_back_asks_only_for_what_is_in_hand(self):
        self.doc('original', {'id': 'w', 'phase': {'phase': 'queued'}})
        self.assertEqual(self.deploy('--close')[0], 3)
        self.doc('original', {'id': 'w', 'phase': {'phase': 'submitting'}})
        before = self.pids()
        self.assertEqual((self.deploy('--halt')[0], self.pids()), (3, before))
        self.doc('original', {'id': 'w', 'phase': {'phase': 'queued'}})
        self.assertEqual(self.deploy('--halt')[0], 0)
        self.down()

    def test_a_turn_with_no_adapter_to_do_it_holds_nobody(self):
        ctl('stop', self.unit)
        (self.at / 'no-adapter').touch()
        self.doc('turn', {'id': 'w', 'state': {'state': 'recovering'}})
        self.start()
        code, said = self.deploy('--halt')
        self.assertEqual((code, self.pids()), (0, ['0', '0']), said)


if __name__ == '__main__':
    unittest.main()
