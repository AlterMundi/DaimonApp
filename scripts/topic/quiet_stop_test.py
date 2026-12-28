#!/usr/bin/env python3
"""deploy-topic.sh stops a Topic on a real systemd, which is one of its own (tests/own_manager.py): with that of a host it refuses to run.

The entry here is a stand-in with what the gate reads of one: its store, its two addresses, an adapter and a harness below it. It begins a work when it
is asked by a file, writes it in its store before anything else, and writes `ended` when the test lets it (`go`): a work that began and has no `ended` was cut.
The transcripts are asked by a program of the test, which asks the entry for that work at the look that each case says: so it comes between that look and
what follows it."""
import contextlib
import json
import os
import pathlib
import re
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import unittest.mock

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent.parent / 'tests'))
import own_manager  # noqa: E402

if __name__ == '__main__':
    own_manager.own()
# The real one: deploy-topic.sh asks it what goes on in the groups of the commands.
PROGRAM = pathlib.Path(os.environ.get('DAIMON_TEST_BIN') or HERE.parent.parent / 'target/debug').resolve() / 'daimon-entry'
UNITS = pathlib.Path(os.environ['XDG_RUNTIME_DIR']) / 'systemd/user'
ENTRY = r'''
import http.server, json, os, pathlib, signal, socketserver, sqlite3, subprocess, sys, threading, time
at = pathlib.Path(sys.argv[1]).parent
deaf = (at / 'deaf').exists()  # a TERM waits until the test takes that away
if deaf: signal.pthread_sigmask(signal.SIG_BLOCK, [signal.SIGTERM])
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
    if deaf and not (at / 'deaf').exists(): deaf = signal.pthread_sigmask(signal.SIG_UNBLOCK, [signal.SIGTERM]) and False
    if (at / 'command-below').exists():
        (at / 'command-below').unlink()
        subprocess.Popen(['systemd-run', '--user', '--scope', '--quiet', '--collect', '--slice=work.slice', f'--unit=run-{at.name}.below', 'sleep', '1000'])
    if (at / 'begin').exists():
        kind, first, last = WORKS[(at / 'begin').read_text()]
        (at / 'begin').unlink()
        keep(kind, 'w', first); (at / 'begun').touch()
        while not (at / 'go').exists(): time.sleep(0.01)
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


# For the program that is asked for the transcripts: whether the entry is stopped, which is so at the last look alone.
STOPPED = '''import pathlib, time
at = pathlib.Path({at!r})
stopped = ") T " in pathlib.Path("/proc/" + (at / "up").read_text() + "/stat").read_text()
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
        own_manager.guard()  # also when it is imported
        held = tempfile.TemporaryDirectory(prefix='quiet-')
        self.addCleanup(held.cleanup)
        self.home = pathlib.Path(held.name)
        self.name = f'quiet{os.getpid()}'
        self.unit, self.relay = f'daimon-{self.name}', f'daimon-{self.name}-relay'
        self.at = self.home / f'.local/state/{self.unit}'
        for d in ('core', 'bin'):
            (self.at / d).mkdir(parents=True)
        (self.home / 'releases').mkdir()
        self.release = self.home / 'release'
        self.released(self.release)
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
        self.addCleanup(self.forgotten)
        for unit in (self.unit, self.relay):
            self.addCleanup((UNITS / f'{unit}.service').unlink, missing_ok=True)
        (UNITS / f'{self.relay}.service').write_text('[Service]\nExecStart=/bin/sleep 1000\n[Install]\nWantedBy=default.target\n')
        self.addCleanup(self.gone)
        self.restarts('on-failure', 0.1)
        ctl('enable', self.unit, self.relay)
        self.start()

    def released(self, at):
        """The scripts of a release, with its program beside them."""
        shutil.copytree(HERE, at / 'scripts/topic', ignore=shutil.ignore_patterns('__pycache__'))
        (at / 'bin').mkdir()
        (at / 'bin/daimon-entry').symlink_to(PROGRAM)
        self.script = self.script or at / 'scripts/topic/deploy-topic.sh'

    script = None

    def restarts(self, when, seconds, limit=0):
        (UNITS / f'{self.unit}.service').write_text(f'[Unit]\nStartLimitIntervalSec=60\nStartLimitBurst={limit or 1000}\n[Service]\nExecStart={sys.executable} {self.at}/bin/daimon-entry {self.at}/entry.json\n'
                                                    f'Restart={when}\nRestartSec={seconds}\nKillMode=process\n[Install]\nWantedBy=default.target\n')
        ctl('daemon-reload')

    def group(self):
        """Of this manager's, or none: never the one of all."""
        said = ctl('show', '-p', 'ControlGroup', '--value', self.unit)
        return pathlib.Path(f'/sys/fs/cgroup{said}' if said.endswith(f'/{self.unit}.service') and '/own-manager-' in said else '/nowhere')

    def members(self):
        """{pid: state} of the processes of its cgroup."""
        out = {}
        with contextlib.suppress(FileNotFoundError):
            for pid in (self.group() / 'cgroup.procs').read_text().split():
                with contextlib.suppress(FileNotFoundError, ProcessLookupError):
                    out[int(pid)] = pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(') ', 1)[1][0]
        return out

    def stopped(self):
        """All of them, or none: anything else is no answer."""
        states = set(self.members().values()) - {'Z'}
        return True if states == {'T'} else False if 'T' not in states else None

    def signal_all(self, number):
        for pid in self.members():
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, number)

    def between(self):
        """Its entry ends, and the next start is to come."""
        os.kill(int(self.pids()[0]), signal.SIGKILL)
        until(lambda: self.active() == 'activating')

    def active(self):
        return ctl('show', '-p', 'ActiveState', '--value', self.unit)

    def nothing_is_left(self):
        self.assertFalse((UNITS / f'{self.unit}.service.d/closing.conf').exists())
        self.assertNotIn('closing', ctl('show', '-p', 'DropInPaths', '--value', self.unit))

    def start(self):
        (self.at / 'up').unlink(missing_ok=True)
        ctl('start', self.relay, self.unit)
        until((self.at / 'up').exists)
        time.sleep(0.5)

    def gone(self):
        self.signal_all(signal.SIGCONT)
        shutil.rmtree(UNITS / f'{self.unit}.service.d', ignore_errors=True)
        ctl('disable', self.unit, self.relay)
        ctl('stop', self.unit, self.relay)
        ctl('reset-failed', self.unit, self.relay)

    def forgotten(self):
        """The manager lets go of a unit some time after its file is away, and `guard` takes one that is there for a Topic."""
        ctl('daemon-reload')
        until(lambda: self.unit not in ctl('list-units', '--all', '--plain', '--no-legend', f'{self.unit}*'))

    def enabled(self):
        return [ctl('is-enabled', u) or 'no unit' for u in (self.unit, self.relay)]

    def pids(self):
        return [ctl('show', '-p', 'MainPID', '--value', u) for u in (self.unit, self.relay)]

    def env(self):
        return {**os.environ, 'HOME': str(self.home), 'DAIMON_CORE_RELEASES': str(self.home / 'releases'), 'DAIMON_TOPIC_UNFINISHED': str(self.at / 'looks.py')}

    def deploy(self, what):
        done = subprocess.run(['/bin/bash', str(self.script), what, self.name], capture_output=True, text=True, env=self.env(), timeout=120)
        return done.returncode, done.stdout + done.stderr

    def doc(self, kind, body):
        with contextlib.closing(sqlite3.connect(self.at / 'core/core.sqlite')) as db, db:
            db.execute('INSERT OR REPLACE INTO docs VALUES (?, ?, ?)', (kind, 'w', json.dumps(body)))

    def down(self):
        self.assertEqual(self.pids(), ['0', '0'])
        until((self.at / 'adapter-ended').exists)  # it went on: it saw that its entry is gone

    def test_one_at_rest_is_closed_and_starts_again(self):
        code, said = self.deploy('--close')
        self.assertEqual(code, 0, said)
        self.down()
        self.start()
        self.assertNotIn('0', self.pids())

    def test_what_begins_after_a_look_is_not_cut(self):
        for work in ('turn', 'send', 'continuation'):
            for look in (2, 3):  # after the last one of a Topic that runs; after the one before it is stopped
                with self.subTest(work=work, after=look):
                    for name in ('looks', 'begun', 'ended', 'go'):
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
                    (self.at / 'go').touch()
                    self.assertEqual(until(lambda: (self.at / 'ended').exists() and (self.at / 'ended').read_text()), 'once ')
                    time.sleep(0.3)

    def test_nothing_begins_after_the_last_look(self):
        (self.at / 'asks').write_text('4 turn')
        code, said = self.deploy('--close')
        self.assertEqual((code, (self.at / 'begun').exists(), (self.at / 'begin').exists()), (0, False, True), said)
        self.down()

    def test_what_only_the_last_look_finds_goes_on(self):
        (self.at / 'looks.py').write_text(STOPPED.format(at=str(self.at)) + 'print(int(stopped))\n')
        before = self.pids()
        for what in ('--close', '--halt'):
            with self.subTest(what):
                code, said = self.deploy(what)
                self.assertEqual((code, self.pids(), self.active()), (3, before, 'active'), said)
                self.assertIs(self.stopped(), False)
        self.nothing_is_left()

    def command(self):
        """(its PID, its state) of a command that left its parent and its session, as Codex starts them: nothing but its group says whose it is.
        It has the name of the helper of builds, the only one that keeps no Topic, until it is told by a signal to have another."""
        (self.at / 'sccache').symlink_to(sys.executable)
        code = 'import os, signal, time\nif os.fork(): os._exit(0)\nos.setsid()\nif os.fork(): os._exit(0)\n' \
               'signal.signal(signal.SIGUSR1, lambda *_: open("/proc/self/comm", "w").write("work"))\n' f'open({str(self.at / "command")!r}, "w").write(str(os.getpid()))\ntime.sleep(1000)\n'
        self.scope = f'run-daimon-{self.name}.1.scope'
        subprocess.run(['/usr/bin/systemd-run', '--user', '--scope', '--quiet', '--collect', '--slice=work.slice', f'--unit={self.scope}', '--', self.at / 'sccache', '-c', code], check=True, timeout=30)
        pid = until(lambda: (self.at / 'command').exists() and (self.at / 'command').read_text())
        self.addCleanup(ctl, 'stop', self.scope)
        self.assertIn(f'/work.slice/{self.scope}', pathlib.Path(f'/proc/{pid}/cgroup').read_text())
        return pid, lambda: pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(') ', 1)[1][0]

    def told_at_the_last_look(self, pid):
        """Its signal comes while it is stopped: so it is found only once the entry has ended."""
        (self.at / 'looks.py').write_text(STOPPED.format(at=str(self.at)) + f'import os, signal\nif stopped: os.kill({pid}, signal.SIGUSR1)\nprint(0)\n')

    def unattended(self, pid):
        os.kill(int(pid), signal.SIGUSR1)
        until(lambda: pathlib.Path(f'/proc/{pid}/comm').read_text() == 'work\n')

    def test_the_commands_in_their_own_group_are_stopped_with_it_and_go_on(self):
        pid, state = self.command()
        (self.at / 'looks.py').write_text(STOPPED.format(at=str(self.at)) + f'if stopped: (at / "seen").write_text(pathlib.Path("/proc/{pid}/stat").read_text())\n'
                                          'print(int(stopped and (at / "busy").exists()))\n')
        (self.at / 'busy').touch()
        # The last look alone finds it: it is stopped with the rest and goes on, and so does the Topic.
        before = self.pids()
        code, said = self.deploy('--halt')
        self.assertEqual((code, (self.at / 'seen').read_text().rsplit(') ', 1)[1][0], until(lambda: state() == 'S'), self.pids()), (3, 'T', True, before), said)
        (self.at / 'busy').unlink()
        self.unattended(pid)
        (self.at / 'looks.py').write_text('print(0)\n')
        # Nothing that runs answers for it: that alone keeps the Topic, whoever closes it, and says which it is and how a person ends it.
        for act in ('--close', '--halt', '--open'):
            if act == '--open':
                self.did_not_open()
            code, said = self.deploy(act)
            self.assertEqual((code, self.pids(), state(), self.enabled()), (3, before, 'S', ['enabled'] * 2), said)
            self.assertIn(f'PID {pid} goes on', said)
            self.assertIn(f'systemctl --user stop {self.scope}', said)
        (self.at / 'release.json').unlink()
        ctl('stop', self.scope)
        self.assertEqual(self.deploy('--close')[0], 0)
        self.down()
        self.nothing_is_left()

    def did_not_open(self):
        """An opening of the one that runs finds it open, and that no release can take it: it stops it."""
        (self.at / 'release.json').write_text(json.dumps({'silent': {'no': True, 'at': int(time.time()) + 1000}}))

    def test_what_is_found_once_it_has_ended_is_named_and_nothing_is_undone_for_it(self):
        """The stop was decided with all of it stopped. A failed opening ends as it does with none: stopped, and its units removed."""
        for act, ends in (('--close', 0), ('--halt', 0), ('--open', 1)):
            with self.subTest(act):
                pid, state = self.command()
                self.told_at_the_last_look(pid)
                if act == '--open':
                    self.did_not_open()
                code, said = self.deploy(act)
                self.assertEqual((code, self.pids(), state(), (self.at / 'stopping').exists()), (ends, ['0', '0'], 'S', False), said)
                self.assertIn(f'PID {pid} goes on unattended until it ends, or: systemctl --user stop {self.scope}', said)
                self.assertNotIn('left as it is', said)
                self.nothing_is_left()
                ctl('stop', self.scope)
                for name in ('sccache', 'command'):
                    (self.at / name).unlink()
                if act != '--open':
                    ctl('enable', self.unit, self.relay)
                    self.start()

    def test_what_cannot_be_looked_at_once_it_has_ended_is_said_and_it_stays_stopped(self):
        program, once = self.release / 'bin/daimon-entry', self.home / 'once'
        once.write_text('#!/bin/bash\nrm "$0"\necho \'{"ok": true, "left": []}\'\n')
        once.chmod(0o755)
        # The last thing that is read before its TERM is that of its signals, and then what is in hand: that takes the only answer there is.
        self.tool('sed', f'if [[ "$*" = *SigCgt* ]]; then mv {once} {program}; fi; exec REAL "$@"\n')
        code, said = self.deploy('--halt')
        self.assertEqual((code, 'could not be looked at' in said, self.pids(), (self.at / 'stopping').exists()), (0, True, ['0', '0'], False), said)

    def test_one_that_is_off_and_disabled_stays_so_whatever_read_fails(self):
        state = 'show -p ActiveState -p MainPID -p Job'
        self.tool('systemctl', 'for f in AT/fail0 AT/fail1; do if [ -e $f ] && [ "$*" = "$(cat $f)" ] && rm $f; then exit 1; fi; done 2>/dev/null; exec REAL "$@"\n')
        for commands in (False, True):
            if commands:
                pid, _ = self.command()
                self.unattended(pid)
            for fails in ((), (state,), (state, 'show -p MainPID --value')):
                with self.subTest(command=commands, fails=fails):
                    ctl('stop', self.unit, self.relay)
                    ctl('disable', self.unit, self.relay)
                    self.assertEqual((self.pids(), self.enabled()), (['0', '0'], ['disabled'] * 2))
                    for n, read in enumerate(fails):
                        (self.at / f'fail{n}').write_text(f'--user {read} {self.unit}')
                    code, said = self.deploy('--halt')
                    self.assertEqual((code, self.pids(), self.enabled(), (self.at / 'stopping').exists()), (0, ['0', '0'], ['disabled'] * 2, False), said)
                    self.assertEqual([p.name for p in self.at.glob('fail?')], [], said)
                    if commands:
                        self.assertTrue(f'PID {pid} goes on' in said or 'could not be looked at' in said, said)
                    self.nothing_is_left()

    def test_nothing_that_starts_is_in_what_stops(self):
        script = (HERE / 'deploy-topic.sh').read_text()
        body = script[script.index('\nquiet_stop() {'):]
        body = re.sub(r'(?m)(^|\s)#.*$', '', body[:body.index('\n}\n')])
        self.assertIn('systemctl --user stop', body)
        self.assertEqual(re.findall(r'go_on|let_go|\b(?:start|restart|enable|reenable)\b(?!\))', body), [])

    def test_an_opening_that_keeps_ending_owes_no_start(self):
        """It was told nothing, and its opener tries it again: a start that is owed would be done at each tick, and nobody would hear that it failed."""
        self.restarts('on-failure', 3)
        self.did_not_open()
        self.tool('sed', 'if [[ "$*" = *SigCgt* ]]; then kill -KILL $(cat AT/up); exit 1; fi; exec REAL "$@"\n')
        code, said = self.deploy('--open')
        self.assertEqual((code, (self.at / 'stopping').exists()), (1, False), said)
        until(lambda: self.active() == 'active')
        self.nothing_is_left()

    def test_a_group_that_cannot_be_listed_is_not_an_empty_one(self):
        pid, state = self.command()
        self.unattended(pid)
        (self.at / 'looks.py').write_text('print(0)\n')
        group = pathlib.Path('/sys/fs/cgroup' + pathlib.Path(f'/proc/{pid}/cgroup').read_text().strip().removeprefix('0::'))
        before, mode = self.pids(), group.stat().st_mode
        for at in (group, group.parent):  # the search in it, and in the slice of all
            was = at.stat().st_mode
            at.chmod(0o300)
            try:
                for act in ('--close', '--halt'):
                    with self.subTest(at=at.name, act=act):
                        code, said = self.deploy(act)
                        self.assertEqual((code, 'could not be looked at' in said, self.pids(), state()), (3, True, before, 'S'), said)
            finally:
                at.chmod(was)
        self.assertEqual(group.stat().st_mode, mode)

    def test_a_reader_that_says_no_whole_answer_does_not_say_none(self):
        before, program = self.pids(), self.release / 'bin/daimon-entry'
        for text in ('exit 1', 'kill -9 $$', 'echo \'{"ok": true, "left": []}\'; exit 1', '', 'echo "[]"', 'echo \'{"ok": true}\'', 'echo \'{"ok": true, "left": [""]}\''):
            with self.subTest(text):
                program.unlink()
                program.write_text(f'#!/bin/bash\n{text}\n')
                program.chmod(0o755)
                code, said = self.deploy('--close')
                self.assertEqual((code, 'could not be looked at' in said, self.pids()), (3, True, before), said)

    def test_a_look_is_of_the_topic_asked_about_whoever_asks(self):
        self.addCleanup(ctl, 'stop', f'run-{self.unit}.below.scope', f'run-daimon-asks{self.name}.own.scope')
        (self.at / 'command-below').touch()  # one of the entry that runs
        until(lambda: ctl('is-active', f'run-{self.unit}.below.scope') == 'active')
        look = [str(PROGRAM), 'rollback-check', str(self.at / 'entry.json'), '--for', '999', '--look']
        by = self.home / 'by-another-topic'
        by.write_text(f"""#!/bin/bash
systemd-run --user --scope --quiet --collect --slice=work.slice --unit=run-daimon-asks{self.name}.own sleep 1000 &
until [ "$(systemctl --user is-active run-daimon-asks{self.name}.own.scope)" = active ]; do sleep 0.05; done
{' '.join(look)} >{by}.said
""")

        def asked():
            outside = subprocess.run(look, capture_output=True, text=True, timeout=60).stdout
            ctl('stop', f'run-daimon-asks{self.name}.own.scope')
            subprocess.run(['/usr/bin/systemd-run', '--user', '--wait', '--collect', '--quiet', f'--unit=daimon-asks{self.name}', '/bin/bash', str(by)], check=False, timeout=60)
            return [json.loads(said)['blockers'] for said in (outside, pathlib.Path(f'{by}.said').read_text())]
        self.assertEqual(asked(), [[], []])
        pid, _ = self.command()
        self.unattended(pid)
        for blockers in asked():
            self.assertEqual([f'PID {pid} goes on' in b for b in blockers], [True], blockers)

    def test_it_goes_on_whoever_is_killed(self):
        (self.at / 'looks.py').write_text(STOPPED.format(at=str(self.at)) + 'if stopped:\n    (at / "held").touch()\n    time.sleep(60)\nprint(0)\n')
        before = self.pids()
        for who in ('its unit', 'who asked'):
            with self.subTest(killed=who):
                (self.at / 'held').unlink(missing_ok=True)
                p = subprocess.Popen(['/bin/bash', str(self.script), '--close', self.name], env=self.env(), stdout=subprocess.DEVNULL, start_new_session=True)
                until((self.at / 'held').exists)
                if who == 'who asked':
                    os.killpg(p.pid, signal.SIGKILL)
                ctl('kill', '--kill-whom=main', '--signal=KILL', f'closing-{self.unit}')
                p.wait(timeout=30)
                until(lambda: self.stopped() is False)
                self.assertEqual(self.pids(), before)
        (self.at / 'looks.py').write_text('print(0)\n')
        self.assertEqual(self.deploy('--close')[0], 0)
        self.down()

    # ---- who asked ends, or never had it ------------------------------------

    def tool(self, name, text):
        """In front of a program of the host, for deploy-topic.sh and what it starts."""
        tools = self.home / 'tools'
        tools.mkdir(exist_ok=True)
        (tools / name).write_text('#!/bin/bash\n' + text.replace('REAL', shutil.which(name)).replace('AT', str(self.at)).replace('UNIT', self.unit))
        (tools / name).chmod(0o755)
        patch = unittest.mock.patch.dict(os.environ, PATH=f'{tools}:{os.environ["PATH"].removeprefix(f"{tools}:")}')
        patch.start()
        self.addCleanup(patch.stop)

    def asked(self, what, script=None):
        out = open(self.at / 'said', 'w+')  # noqa: SIM115
        self.addCleanup(out.close)
        p = subprocess.Popen(['/bin/bash', str(script or self.script), what, self.name], env=self.env(), stdout=out, stderr=out, start_new_session=True)
        self.addCleanup(lambda: p.poll() is None and p.kill())
        return p

    def test_with_only_the_waiter_killed_nothing_is_let_go_before_the_stop(self):
        """What closes it is held just before its TERM."""
        self.tool('systemd-run', 'echo $$ >AT/waiter; exec REAL "$@"\n')
        # The last thing that is read before it is that of the signals of the entry.
        self.tool('sed', 'if [[ "$*" = *SigCgt* ]]; then touch AT/barrier; while [ ! -e AT/release ]; do sleep 0.05; done; fi; exec REAL "$@"\n')
        p = self.asked('--halt')
        until((self.at / 'barrier').exists)
        self.assertTrue(self.stopped())
        os.kill(int((self.at / 'waiter').read_text()), signal.SIGKILL)
        (self.at / 'begin').write_text('send')
        time.sleep(3)
        self.assertEqual((self.stopped(), (self.at / 'begun').exists(), p.poll()), (True, False, None), (self.at / 'said').read_text())
        (self.at / 'release').touch()
        self.assertEqual(p.wait(timeout=60), 0, (self.at / 'said').read_text())
        self.down()
        self.assertFalse((self.at / 'begun').exists() or (self.at / 'stopping').exists())
        self.nothing_is_left()

    def test_with_only_the_waiter_killed_a_send_from_before_the_stop_ends_once(self):
        self.tool('systemd-run', """echo $$ >AT/waiter
if mkdir AT/first 2>/dev/null; then echo send >AT/begin.new; truncate -s -1 AT/begin.new; mv AT/begin.new AT/begin; while [ ! -e AT/begun ]; do sleep 0.02; done; fi
exec REAL "$@"
""")
        (self.at / 'looks.py').write_text(STOPPED.format(at=str(self.at)) + 'if stopped:\n    (at / "barrier").touch()\n    while not (at / "release").exists(): time.sleep(0.05)\nprint(0)\n')
        before, p = self.pids(), self.asked('--close')
        until((self.at / 'barrier').exists)
        os.kill(int((self.at / 'waiter').read_text()), signal.SIGKILL)
        time.sleep(1)
        self.assertEqual((self.stopped(), p.poll()), (True, None))
        (self.at / 'release').touch()
        self.assertNotIn(p.wait(timeout=60), (0, 5), (self.at / 'said').read_text())
        self.assertEqual((self.pids(), self.stopped()), (before, False))
        (self.at / 'go').touch()
        self.assertEqual(until(lambda: (self.at / 'ended').exists() and (self.at / 'ended').read_text()), 'once ')
        self.nothing_is_left()

    def test_what_another_stop_stopped_is_not_let_go_by_who_could_make_none(self):
        """The other one comes after the first check of this one. With its bound over, it is not known: exit 5, and the next act finds out."""
        self.released(self.home / 'copy')
        copy = self.home / 'copy/scripts/topic'
        script = (copy / 'deploy-topic.sh').read_text()
        self.assertEqual(script.count('SECONDS + 200'), 1)
        (copy / 'deploy-topic.sh').write_text(script.replace('SECONDS + 200', 'SECONDS + 4'))
        closing = f'closing-{self.unit}'
        self.addCleanup(ctl, 'stop', closing)
        self.tool('systemd-run', f'REAL --user --collect --quiet --unit={closing} /bin/sleep 600; for p in $(cat {self.group()}/cgroup.procs); do echo "$p $(sed "s/.*) //" /proc/$p/stat | cut -d" " -f20)" >>AT/stopping; kill -STOP $p; done; exec REAL "$@"\n')
        before, p = self.pids(), self.asked('--close', copy / 'deploy-topic.sh')
        self.assertEqual(p.wait(timeout=90), 5, (self.at / 'said').read_text())
        self.assertIn('not known', (self.at / 'said').read_text())
        self.assertEqual((self.stopped(), self.pids(), (self.at / 'stopping').exists()), (True, before, True))
        self.assertEqual(self.asked('--again', copy / 'deploy-topic.sh').wait(timeout=60), 5, 'only with what closes it down')
        self.assertTrue(self.stopped())
        ctl('stop', closing)
        self.assertEqual(self.deploy('--again')[0], 0)
        self.assertEqual((self.stopped(), self.pids(), (self.at / 'stopping').exists()), (False, before, False))

    def test_what_a_failed_end_of_the_stop_left_is_let_go_by_the_next_act(self):
        """Its ExecStopPost does nothing, with all of it stopped and its next start held."""
        self.tool('systemd-run', """args=(); for a in "$@"; do case "$a" in ExecStopPost=*) a=ExecStopPost=/bin/false;; esac; args+=("$a"); done
mkdir -p "$XDG_RUNTIME_DIR/systemd/user/UNIT.service.d"; printf '[Service]\nExecCondition=/bin/false\n' >"$XDG_RUNTIME_DIR/systemd/user/UNIT.service.d/closing.conf"
REAL --user --wait --collect --quiet /bin/systemctl --user daemon-reload; exec REAL "${args[@]}"
""")
        (self.at / 'looks.py').write_text(STOPPED.format(at=str(self.at)) + 'print(int(stopped))\n')
        before = self.pids()
        code, said = self.deploy('--close')
        self.assertEqual((code, self.pids(), self.stopped(), (self.at / 'stopping').exists()), (5, before, True, True), said)
        self.assertEqual(self.deploy('--again')[0], 0)
        self.assertEqual((self.pids(), self.stopped(), (self.at / 'stopping').exists()), (before, False, False))
        self.nothing_is_left()

    def test_only_one_that_owes_a_start_is_started(self):
        ctl('stop', self.unit, self.relay)
        for owed, down in ((None, True), ('', True), ('1 1\n', True), ('restart\n', False)):
            with self.subTest(owed=owed):
                if owed is not None:
                    (self.at / 'stopping').write_text(owed)
                self.assertEqual(self.deploy('--again')[0], 0)
                self.assertEqual((self.pids() == ['0', '0'], '0' in self.pids(), (self.at / 'stopping').exists()), (down, down, False))

    def again(self):
        """The tick of the opener, on this Topic."""
        done = subprocess.run([sys.executable, '-B', '-c', f"""
import pathlib, sys; sys.path.insert(0, {str(HERE)!r}); import open_topic as o
h = o.Host.__new__(o.Host); h.troubles = []; h.releases = pathlib.Path({str(self.home / 'releases')!r}); h.again(); print(h.troubles)"""],
                              env=self.env(), capture_output=True, text=True, timeout=120)
        self.assertEqual(done.returncode, 0, done.stderr)
        return done.stdout.strip().splitlines()[-1]

    def test_one_that_a_person_stops_after_a_busy_act_stays_down(self):
        (self.at / 'looks.py').write_text(STOPPED.format(at=str(self.at)) + 'print(int(stopped))\n')
        self.assertEqual(self.deploy('--close')[0], 3)
        self.assertFalse((self.at / 'stopping').exists())
        ctl('stop', self.unit, self.relay)
        self.assertEqual((self.again(), self.pids()), ('[]', ['0', '0']))

    def test_what_somebody_else_paused_stays_so(self):
        """The next entry, in the same cgroup; what is owed names the processes of the one before."""
        was = self.pids()[0]
        born = pathlib.Path(f'/proc/{was}/stat').read_text().rsplit(') ', 1)[1].split()[19]
        ctl('restart', self.unit)
        until(lambda: self.pids()[0] not in ('0', was))
        main = int(self.pids()[0])
        os.kill(main, signal.SIGSTOP)
        (self.at / 'stopping').write_text(f'{was} {born}\n{main} {born}\n')  # and its number, had it been given again
        self.assertEqual((self.again(), self.members()[main], self.pids()[0]), ('[]', 'T', str(main)))
        self.assertFalse((self.at / 'stopping').exists())

    def test_one_that_took_its_place_at_the_last_look_is_not_let_go(self):
        self.holds()
        was, p = self.pids()[0], self.asked('--close')
        until((self.at / 'barrier').exists)
        (self.at / 'up').unlink()
        ctl('restart', self.unit)
        until((self.at / 'up').exists)
        main = int(self.pids()[0])
        self.assertNotIn(str(main), ('0', was))
        (self.at / 'begin.new').write_text('send')
        (self.at / 'begin.new').rename(self.at / 'begin')
        until((self.at / 'begun').exists)
        os.kill(main, signal.SIGSTOP)
        (self.at / 'release').touch()
        self.assertEqual(p.wait(timeout=60), 3, (self.at / 'said').read_text())
        self.assertEqual((self.members()[main], (self.at / 'stopping').exists()), ('T', False))
        os.kill(main, signal.SIGCONT)
        (self.at / 'go').touch()
        self.assertEqual(until(lambda: (self.at / 'ended').exists() and (self.at / 'ended').read_text()), 'once ')
        self.nothing_is_left()

    def test_a_close_whose_end_left_the_next_start_held_is_not_told_as_done(self):
        self.restarts('always', 0.1)
        self.tool('systemd-run', 'args=(); for a in "$@"; do case "$a" in ExecStopPost=*) a=ExecStopPost=/bin/false;; esac; args+=("$a"); done; exec REAL "${args[@]}"\n')
        code, said = self.deploy('--close')
        self.assertEqual((code, self.pids()[0], 'restart' in (self.at / 'stopping').read_text()), (5, '0', True), said)
        self.assertEqual(self.again(), '[]')
        self.assertNotIn('0', self.pids())
        self.assertFalse((self.at / 'stopping').exists())
        self.nothing_is_left()

    def test_one_that_was_told_to_end_and_has_not_yet_is_owed_a_start_until_another_one_runs(self):
        """Its TERM reaches it long after the act. Whoever looks meanwhile neither says that it goes on nor starts anything."""
        (self.at / 'release.json').write_text('{"opened": 1}')
        for act in ('--close', '--halt'):
            with self.subTest(act=act):
                (self.at / 'deaf').touch()
                ctl('stop', self.unit)
                self.start()
                main, owed = self.pids()[0], self.at / 'stopping'
                code, said = self.deploy(act)
                self.assertEqual((code, self.pids()[0], owed.read_text().split()), (5, main, ['restart']), said)
                for look in (self.again, lambda: self.deploy('--open')[1], self.again):
                    self.assertIn('not known', look())
                    self.assertEqual((self.pids()[0], owed.read_text().split()), (main, ['restart']))
                (self.at / 'deaf').unlink()
                until(lambda: self.pids()[0] == '0')
                self.assertEqual(self.again(), '[]')
                self.assertNotIn(self.pids()[0], ('0', main))
                self.assertNotEqual(self.pids()[1], '0')
                self.assertFalse(owed.exists())
                self.nothing_is_left()

    def test_one_that_was_not_told_to_end_goes_on_as_it_is(self):
        """What closes it died before its signal: nothing is started again."""
        before = self.pids()
        (self.at / 'stopping').write_text('restart\n')
        self.assertEqual((self.again(), self.pids(), (self.at / 'stopping').exists()), ('[]', before, False))

    def test_what_cannot_be_taken_away_is_said_and_stays_owed(self):
        """The condition of a stop of before: its file cannot be removed, or systemd is not told that it was."""
        for tool, text, runs in (('rm', '[[ "$*" = *closing.conf* ]] && exit 1; exec REAL "$@"\n', False),
                                 ('systemctl', '[[ "$*" = *daemon-reload* ]] && exit 1; exec REAL "$@"\n', True)):
            with self.subTest(fails=tool):
                if not runs:
                    ctl('stop', self.unit, self.relay)
                before = self.pids()
                (UNITS / f'{self.unit}.service.d').mkdir()
                (UNITS / f'{self.unit}.service.d/closing.conf').write_text('[Service]\nExecCondition=/bin/false\n')
                ctl('daemon-reload')
                (self.at / 'stopping').write_text('restart\n')
                self.tool(tool, text)
                self.assertIn('could not be taken away', self.again())
                self.assertEqual((self.pids(), (self.at / 'stopping').read_text().split()), (before, ['restart']))
                (self.home / 'tools' / tool).unlink()
                self.assertEqual(self.again(), '[]')
                self.assertNotIn('0', self.pids())
                self.assertFalse((self.at / 'stopping').exists())
                self.nothing_is_left()

    def test_one_that_does_not_run_after_its_start_is_said_and_stays_owed(self):
        ctl('stop', self.unit, self.relay)
        (self.at / 'stopping').write_text('restart\n')
        self.tool('systemctl', '[[ "$*" = *" start "* ]] && exit 0; exec REAL "$@"\n')
        self.assertIn('not known', self.again())
        self.assertTrue((self.at / 'stopping').exists())

    def test_a_close_that_is_cut_before_its_end_owes_a_start_and_a_whole_one_does_not(self):
        self.tool('systemctl', 'if [[ "$*" = *" disable "* ]]; then kill -KILL $PPID; exit 1; fi; exec REAL "$@"\n')
        self.assertEqual(self.deploy('--close')[0], -signal.SIGKILL)
        self.assertEqual(self.pids(), ['0', '0'])
        (self.home / 'tools/systemctl').unlink()
        self.assertEqual(self.again(), '[]')
        self.assertNotIn('0', self.pids())
        until(lambda: self.active() == 'active')
        time.sleep(1)
        self.assertEqual(self.deploy('--close')[0], 0)
        self.assertFalse((self.at / 'stopping').exists())
        self.assertEqual((self.again(), self.pids()), ('[]', ['0', '0']))

    def test_none_of_these_writes_a_unit_where_the_manager_is_not_its_own(self):
        """With a runtime directory of its own that has no manager: whatever it did, that of a host would not see it."""
        run = self.home / 'no-manager'
        run.mkdir()
        env = {k: v for k, v in os.environ.items() if k not in ('OWN_MANAGER', 'DBUS_SESSION_BUS_ADDRESS')} | {'XDG_RUNTIME_DIR': str(run)}
        journeys = HERE.parent.parent / 'tests/core_journeys'
        for at, code in ((HERE, 'import unittest; unittest.main(module="quiet_stop_test", argv=["x", "Case.test_one_at_rest_is_closed_and_starts_again"])'),
                         (journeys, 'import sys; sys.argv = ["x", "/nowhere/daimon-test-entry", "/nowhere/daimon-reference-adapter"]; import j_unit; j_unit.Unit.start(None)')):
            with self.subTest(at=at.name):
                done = subprocess.run([sys.executable, '-B', '-c', code], cwd=at, env=env, capture_output=True, text=True, timeout=60)
                self.assertNotEqual(done.returncode, 0)
                self.assertIn('refused: this test needs', done.stderr)
                self.assertEqual(list(run.rglob('*')), [])

    def test_what_is_stopped_is_let_go_by_its_owner_and_in_one_other_place(self):
        code = [line.split('#')[0] for line in (HERE / 'deploy-topic.sh').read_text().splitlines()]
        calls = [i for i, line in enumerate(code) if 'let_go' in line and 'let_go()' not in line]
        self.assertEqual([code[i].strip() for i in calls], ['[ "$1" = --let-go ] && { let_go; exit; }', 'let_go || { log "what a stop of before left (its next start held, or some process of it stopped) could not be taken away; nothing else changed"; exit 5; }'])
        self.assertIn('closer_down ||', code[calls[1] - 1])

    def test_no_cgroup_is_frozen_by_anything_here(self):
        words = '(cgroup[.]|systemctl.* |["\'])fre' + 'eze'  # its file, and the verb as a shell and as an argument
        found = subprocess.run(['git', 'grep', '-nE', words, '--', '*.py', '*.sh', '*.rs', 'scripts', '.github'], cwd=HERE.parent.parent, capture_output=True, text=True, timeout=60)
        self.assertEqual((found.returncode, found.stdout), (1, ''), found.stderr)

    # ---- what the group has, and what others do meanwhile -------------------

    def holds(self):
        """The last look waits for `release`, with all stopped."""
        (self.at / 'looks.py').write_text(STOPPED.format(at=str(self.at)) + 'if stopped:\n    (at / "barrier").touch()\n    while not (at / "release").exists(): time.sleep(0.02)\nprint(0)\n')

    def answers(self):
        """The manager, at once."""
        began = time.monotonic()
        self.assertTrue(ctl('show', '-p', 'Version', '--value'))
        self.assertLess(time.monotonic() - began, 5)

    def test_the_manager_answers_whatever_somebody_asks_with_all_stopped(self):
        for act, left in (('start', '0'), ('stop', '0'), ('restart', 'another'), ('kill', 'another')):
            with self.subTest(act):
                for name in ('barrier', 'release', 'adapter-ended'):
                    (self.at / name).unlink(missing_ok=True)
                if '0' in self.pids():
                    self.start()
                self.holds()
                before, p = self.pids()[0], self.asked('--halt')
                until((self.at / 'barrier').exists)
                self.assertTrue(self.stopped())
                verb = ['kill', '--kill-whom=main', '--signal=KILL'] if act == 'kill' else ['--no-block', act]
                ctl(*verb, self.unit)
                for _ in range(20):
                    self.answers()
                    time.sleep(0.1)
                if left == 'another':  # it was started, and runs
                    until(lambda before=before: self.pids()[0] not in ('0', before))
                (self.at / 'release').touch()
                self.assertEqual(p.wait(timeout=100), 0, (self.at / 'said').read_text())
                self.assertEqual(self.pids(), ['0', '0'])
                self.nothing_is_left()

    def test_one_that_left_its_parent_is_stopped_too_and_goes_on(self):
        tick = self.at / 'ticks'
        loose = f'import os, time\nif os.fork(): os._exit(0)\nos.setsid()\nif os.fork(): os._exit(0)\nwhile True:\n    open({str(tick)!r}, "a").write("x")\n    time.sleep(0.02)\n'
        (self.at / 'bin/daimon-entry').write_text((self.at / 'bin/daimon-entry').read_text().replace('(at / \'up\')', f'subprocess.run([sys.executable, "-c", {loose!r}])\n(at / \'up\')', 1))
        ctl('stop', self.unit)
        self.start()
        self.holds()
        p = self.asked('--halt')
        until((self.at / 'barrier').exists)
        size = tick.stat().st_size
        time.sleep(0.5)
        self.assertEqual(tick.stat().st_size, size)
        (self.at / 'release').touch()
        self.assertEqual(p.wait(timeout=60), 0, (self.at / 'said').read_text())
        until(lambda: tick.stat().st_size > size)
        self.signal_all(signal.SIGKILL)

    def test_a_zombie_holds_nobody_and_one_that_does_not_stop_is_work(self):
        entry = (self.at / 'bin/daimon-entry').read_text()
        (self.at / 'bin/daimon-entry').write_text(entry.replace("(at / 'up')", "zombie = subprocess.Popen(['/bin/true'])\n(at / 'up')", 1))
        ctl('stop', self.unit)
        self.start()
        self.assertTrue(subprocess.run(['pgrep', '--runstates', 'Z', '-P', self.pids()[0]], capture_output=True, timeout=30).stdout)
        # One that somebody makes go on each time, as one of another user that cannot be stopped.
        [adapter] = [p for p in self.members() if 'test-adapter' in pathlib.Path(f'/proc/{p}/cmdline').read_text()]
        name = subprocess.run(['systemd-run', '--user', '--collect', '--quiet', f'--unit=again-{self.name}', '/bin/bash', '-c',
                               f'while :; do kill -CONT {adapter}; done'], timeout=30)
        self.assertEqual(name.returncode, 0)
        before = self.pids()
        code, said = self.deploy('--close')
        ctl('stop', f'again-{self.name}')
        self.assertEqual((code, self.pids(), self.stopped()), (3, before, False), said)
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

    def test_a_send_of_the_next_automatic_start_is_not_cut(self):
        """Whoever reads that nothing runs, between two starts, has its answer once the next one runs and sends: what is done with that answer is seen."""
        self.restarts('on-failure', 3)
        tools = self.home / 'tools'
        tools.mkdir()
        (tools / 'systemctl').write_text(f'''#!/bin/bash
said=$({shutil.which('systemctl')} "$@"); code=$?
if [[ " $* " = *" show "*" {self.unit} "* && " $* " = *MainPID* && ( $said = 0 || $said = *MainPID=0* ) ]] && mkdir "{self.home}/told" 2>/dev/null; then
  for _ in {{1..200}}; do [ -e "{self.at}/begun" ] && break; sleep 0.05; done
fi
[ -z "$said" ] || printf '%s\\n' "$said"; exit $code
''')
        (tools / 'systemctl').chmod(0o755)
        self.between()
        (self.at / 'begin').write_text('send')
        goes = threading.Timer(12, (self.at / 'go').touch)
        goes.start()
        self.addCleanup(goes.join)
        with unittest.mock.patch.dict(os.environ, PATH=f'{tools}:{os.environ["PATH"]}'):
            code, said = self.deploy('--halt')
        self.assertTrue((self.home / 'told').exists() and (self.at / 'begun').exists(), said)
        # It ends in some of the looks of --halt, and then the entry is stopped.
        self.assertEqual((code, (self.at / 'ended').exists() and (self.at / 'ended').read_text()), (0, 'once '), said)
        self.down()
        self.nothing_is_left()

    def test_one_that_ends_at_each_start_is_stopped(self):
        """With a next start always to come, and with none any more: systemd gave up."""
        for limit, active in ((0, 'activating'), (2, 'failed')):
            with self.subTest(ends=active):
                (self.at / 'adapter-ended').unlink(missing_ok=True)
                self.restarts('on-failure', 0.3, limit)
                program = (self.at / 'bin/daimon-entry').read_text()
                (self.at / 'bin/daimon-entry').write_text('raise SystemExit(1)')
                os.kill(int(self.pids()[0]), signal.SIGKILL)
                until(lambda active=active: self.active() == active)
                code, said = self.deploy('--halt')
                self.assertEqual(code, 0, said)
                time.sleep(1)
                self.assertIn(self.active(), ('inactive', 'failed'))
                self.down()
                self.nothing_is_left()
                (self.at / 'bin/daimon-entry').write_text(program)
                ctl('reset-failed', self.unit)
                self.start()

    def test_one_whose_next_start_does_not_come_is_left_as_it_is(self):
        self.restarts('on-failure', 300)
        relay = self.pids()[1]
        self.between()
        code, said = self.deploy('--halt')
        self.assertEqual((code, self.active(), self.pids()), (5, 'activating', ['0', relay]), said)
        self.assertEqual(self.again(), '[]')
        self.assertNotIn('0', self.pids())
        self.nothing_is_left()

    def test_one_that_systemd_would_start_again_after_its_stop_stays_down(self):
        self.restarts('always', 0.1)
        code, said = self.deploy('--close')
        self.assertEqual(code, 0, said)
        time.sleep(1)
        self.assertEqual(self.active(), 'inactive')
        self.down()
        self.nothing_is_left()
        self.start()


if __name__ == '__main__':
    unittest.main()
