#!/usr/bin/env python3
"""core_topics.py on a real systemd: a private user manager, with its own home, releases and Topics.

Nothing of the host's own units, configuration or releases is read or written. The entry is a copy of Python that
runs FAKE_ENTRY and the adapter a small C program, so that /proc shows them as it shows the real ones.

usage: core_topics_test.py [-v] [TEST...]     needs systemd, a C compiler, and a user manager or passwordless sudo
"""
import hashlib
import importlib.util
import json
import os
import pathlib
import shutil
import signal
import subprocess
import tempfile
import time
import unittest
import urllib.request

HERE = pathlib.Path(__file__).resolve().parent
PYTHON = os.path.realpath('/usr/bin/python3')
VERSION = subprocess.run([PYTHON, '-c', 'import sys; print("%d.%d" % sys.version_info[:2])'], capture_output=True,
                         text=True, check=True).stdout.strip()

def stamp(ago=0):
    return time.strftime('%Y-%m-%dT%H:%M:%S.000Z', time.gmtime(time.time() - ago + (ago == 0)))


# Rows of a Claude transcript: background work ended, a tool call, a final message.
NOTICE = {'type': 'user', 'message': {'content': '<task-notification><task-id>b1</task-id></task-notification>'}}
TOOL = {'type': 'assistant', 'message': {'stop_reason': 'stop_sequence', 'content': [{'type': 'tool_use'}]}}
FINAL = {'type': 'assistant', 'message': {'stop_reason': 'end_turn', 'content': [{'type': 'text', 'text': 'Done.'}]}}

FAKE_ENTRY = r'''
import http.server, json, os, pathlib, subprocess, sys, time
base = pathlib.Path(sys.orig_argv[0]).parents[1]
def fail(text):
    print(text, file=sys.stderr); os._exit(1)
def load(path):
    c = json.loads(pathlib.Path(path).read_text())
    known = json.loads((base / 'keys.json').read_text())
    if set(c) - set(known):
        raise ValueError(f'bad config: unknown field {sorted(set(c) - set(known))}')
    return c
form = int((base / 'store-form').read_text())
def stored(c):
    file = pathlib.Path(c['dir']) / 'core.sqlite'
    return int(file.read_text()) if file.exists() else 0
if sys.orig_argv[1] == 'rollback-check':
    try:
        c = load(sys.orig_argv[2])
        if stored(c) > form:
            raise ValueError('store of a later release')
        print(json.dumps({'ok': False, 'blockers': ['remove a setting']}))
    except ValueError as e:
        print(json.dumps({'ok': False, 'error': str(e)}))
    sys.stdout.flush(); os._exit(1)
c = load(sys.orig_argv[1])
core = pathlib.Path(c['dir'])
if stored(c) > form or (base / f'crash-{c["conversation"]["name"]}').exists():
    fail('will not start')
(core / 'core.sqlite').write_text(str(max(form, stored(c))))
shut = (base / f'shut-{c["conversation"]["name"]}').exists()
adapters = []
def adapter():
    a = c['adapter']
    more = ['--mcp-servers', a['mcp_servers']] if a.get('mcp_servers') else []
    adapters.append(subprocess.Popen([a['program'], *a['args'], *more], stdin=subprocess.PIPE))
adapter()
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        if self.path == '/spawn':
            adapter(); out = {'pid': adapters[-1].pid}
        elif self.path == '/v1/health':
            out = {'ok': True, 'processes': [{'pid': 1}], 'standing_identity': 'valid'}
        else:
            # A goal chains turns until it is asked to rest, as an entry that knows goal-rest.json does.
            rest = core / 'goal-rest.json'
            rests = rest.exists() and json.loads(rest.read_text())['until_ms'] > time.time() * 1000
            goal = (core / 'goal').exists()
            busy = (core / 'busy').exists() or goal and not rests
            out = {'conversations': [{'id': c['conversation']['id'], 'native_session': 'sid',
                                      'session_state': 'opening' if shut else 'open'}],
                   'turns': [{'state': 'running' if busy else 'finished'}],
                   'goals': [{'status': 'active', 'waiting': None}] if goal else [],
                   'deliveries': [{'state': {'state': 'published'}}]}
        body = json.dumps(out).encode()
        self.send_response(200); self.send_header('Content-Length', str(len(body))); self.end_headers()
        self.wfile.write(body)
host, port = c['status'].split(':')
http.server.ThreadingHTTPServer((host, int(port)), H).serve_forever()
'''

# --check-config refuses while RELEASE/refuse is there; --supervise adopts orphans; --mcp-exec runs a server;
# otherwise it runs --native with its --native-arg until its input closes, as the real one does.
FAKE_ADAPTER = r'''
#define _GNU_SOURCE
#include <libgen.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/wait.h>
#include <unistd.h>
static int run(char **argv, int hold) {
  pid_t p = fork();
  if (!p) { execv(argv[0], argv); _exit(127); }
  if (hold) { char b; while (read(0, &b, 1) > 0) {} kill(p, SIGTERM); return 0; }
  while (waitpid(p, 0, 0) != p) {}
  return 0;
}
int main(int n, char **v) {
  char *native[64] = {0}, me[4096] = {0}; int k = 1;
  if (n > 2 && !strcmp(v[1], "--supervise")) { prctl(PR_SET_CHILD_SUBREAPER, 1); return run(v + 2, 0); }
  if (n > 2 && !strcmp(v[1], "--mcp-exec")) return run(v + 2, 0);
  for (int i = 1; i < n; i++) {
    if (!strcmp(v[i], "--check-config")) {
      if (readlink("/proc/self/exe", me, 4000) < 0) return 3;
      strcat(dirname(dirname(me)), "/refuse");
      if (!access(me, F_OK)) { fprintf(stderr, "refused by the test\n"); return 2; }
      return 0;
    }
    if (!strcmp(v[i], "--native")) native[0] = v[++i];
    else if (!strcmp(v[i], "--native-arg")) native[k++] = v[++i];
  }
  return native[0] ? run(native, 1) : 3;
}
'''

RELAY = r'''
import http.server, sys
port, out = int(sys.argv[1]), sys.argv[2]
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_POST(self):
        with open(out, 'ab') as f: f.write(self.rfile.read(int(self.headers['Content-Length'])) + b'\n')
        self.send_response(200); self.end_headers()
http.server.ThreadingHTTPServer(('127.0.0.1', port), H).serve_forever()
'''

# Commands of this run only, by how long they sleep.
SLEEPS = [str(os.getpid() * 10 + n) for n in range(5)]

HARNESS = 'import sys, time\ntime.sleep(3600)\n'


def wait(what, seen, seconds=40):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = seen()
        if value:
            return value
        time.sleep(0.1)
    raise AssertionError(f'timed out: {what}')


class Host:
    """A private systemd user manager, in a unit of its own of the real one."""

    def __init__(self, root):
        self.home, self.run = root / 'home', root / 'run'
        (self.home / '.config/systemd/user').mkdir(parents=True)
        self.run.mkdir(mode=0o700)
        self.env = {'PATH': '/usr/bin:/bin', 'HOME': str(self.home), 'XDG_RUNTIME_DIR': str(self.run)}
        self.unit = f'core-topics-test-{os.getpid()}-{time.time_ns()}'
        real = {**os.environ, 'XDG_RUNTIME_DIR': f'/run/user/{os.getuid()}'}
        real.pop('DBUS_SESSION_BUS_ADDRESS', None)
        there = subprocess.run(['systemctl', '--user', 'show', '-p', 'Version'], env=real, capture_output=True)
        self.tool = (['systemd-run', '--user'], ['systemctl', '--user']) if there.returncode == 0 else (
            ['sudo', '-n', 'systemd-run', f'--uid={os.getuid()}', f'--gid={os.getgid()}'],
            ['sudo', '-n', 'systemctl'])
        self.real = real
        subprocess.run([*self.tool[0], '--quiet', f'--unit={self.unit}', '--property=Delegate=yes', '--', '/usr/bin/env',
                        '-i', *(f'{k}={v}' for k, v in self.env.items()), '/usr/lib/systemd/systemd', '--user',
                        '--unit=basic.target'], check=True, env=real)
        wait('the private manager', lambda: self.systemctl('is-system-running').stdout.strip() in ('running', 'degraded'))

    def systemctl(self, *args):
        return subprocess.run(['systemctl', '--user', *args], env=self.env, capture_output=True, text=True)

    def close(self):
        subprocess.run([*self.tool[1], 'stop', self.unit], env=self.real, check=True)


class Topics(unittest.TestCase):
    NAMES = ('alpha', 'beta', 'gamma-two')

    @classmethod
    def setUpClass(cls):
        cls.built = tempfile.TemporaryDirectory()
        cls.adapter = pathlib.Path(cls.built.name) / 'adapter'
        subprocess.run(['cc', '-x', 'c', '-O1', '-o', cls.adapter, '-'], input=FAKE_ADAPTER, text=True, check=True)
        cls.addClassCleanup(cls.built.cleanup)

    def setUp(self):
        temporary = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(temporary.cleanup)
        self.root = pathlib.Path(temporary.name)
        self.host = Host(self.root)
        self.addCleanup(self.host.close)
        self.home, self.releases = self.host.home, self.root / 'releases'
        self.units = self.home / '.config/systemd/user'
        self.release('one', script=False)
        self.release('two')
        (self.releases / 'current').symlink_to('one')
        (self.root / 'harness.py').write_text(HARNESS)
        for n, name in enumerate(self.NAMES):
            self.install(name, n)
        self.host.systemctl('daemon-reload')
        self.before = self.files()
        for name in self.NAMES:
            self.systemd('start', f'daimon-{name}-relay', f'daimon-{name}')
        for name in self.NAMES:
            wait(name, lambda name=name: self.runs(name) == 'one' and self.ask(name, '/v1/health'))

    # ---- the fixture

    def release(self, name, script=True, form=1, keys=(), seal=True):
        base = self.releases / name
        for d in ('bin', 'scripts', f'lib/python{VERSION}/site-packages'):
            (base / d).mkdir(parents=True)
        shutil.copy2(PYTHON, base / 'bin/daimon-entry')
        shutil.copy2(self.adapter, base / 'bin/daimon-fake-adapter')
        (base / 'pyvenv.cfg').write_text(f'home = {pathlib.Path(PYTHON).parent}\n')
        site = base / f'lib/python{VERSION}/site-packages'
        (site / 'fake_entry.py').write_text(FAKE_ENTRY)
        (site / 'fake.pth').write_text('import fake_entry\n')
        (base / 'scripts/telegram_relay.py').write_text(RELAY)
        (base / 'scripts/tool.py').write_text(HARNESS)
        (base / 'store-form').write_text(str(form))
        (base / 'keys.json').write_text(json.dumps(
            ['dir', 'adapter', 'adapters', 'conversation', 'status', 'telegram', *keys]))
        if script:
            text = (HERE / 'core_topics.py').read_text()
            quick = text.replace('IDLE_SECONDS, OPEN_SECONDS = 2, 3, 90', 'IDLE_SECONDS, OPEN_SECONDS = 2, 0.3, 6')
            self.assertNotEqual(text, quick)
            (base / 'scripts/core_topics.py').write_text(quick)
        if seal:
            self.seal(name)

    def seal(self, name):
        base = self.releases / name
        (base / 'release.sha256').unlink(missing_ok=True)
        lines = [f'{hashlib.sha256(f.read_bytes()).hexdigest()}  {f.relative_to(base)}\n'
                 for f in sorted(base.rglob('*')) if f.is_file()]
        (base / 'release.sha256').write_text(''.join(lines))

    def install(self, name, n, through='one'):
        """A Topic as the five of today are: its unit, entry.json and MCP list name a release."""
        d, base = self.home / f'.local/state/daimon-{name}', self.releases / through
        (d / 'core').mkdir(parents=True)
        status, relay = 21000 + os.getpid() % 2000 * 10 + 2 * n, 21001 + os.getpid() % 2000 * 10 + 2 * n
        (d / 'mcp-servers.json').write_text(json.dumps({'servers': [
            {'name': 'tool', 'command': '/usr/bin/python3', 'args': [f'{base}/scripts/tool.py'],
             'harnesses': ['claude']}]}, indent=2))
        (d / 'entry.json').write_text(json.dumps({
            'dir': str(d / 'core'), 'status': f'127.0.0.1:{status}', 'telegram': f'http://127.0.0.1:{relay}/bot',
            'conversation': {'id': f'7:{n + 1}', 'name': name, 'harness': 'claude'},
            'adapter': {'program': f'{base}/bin/daimon-fake-adapter', 'profile': 'p',
                        'args': ['--native', '/usr/bin/python3', '--native-arg', str(self.root / 'harness.py')],
                        'mcp_servers': str(d / 'mcp-servers.json')}}, indent=2))
        os.chmod(d / 'entry.json', 0o600)
        (self.units / f'daimon-{name}.service').write_text(
            f'[Service]\nEnvironment=CLAUDE_CONFIG_DIR={self.root}/claude-{name} CODEX_HOME={self.root}/codex '
            f'XDG_RUNTIME_DIR={self.host.run}\n'
            f'ExecStart={base}/bin/daimon-entry %h/.local/state/daimon-{name}/entry.json\n'
            'Restart=on-failure\nKillMode=process\n')
        (self.units / f'daimon-{name}-relay.service').write_text(
            f'[Service]\nExecStart=/usr/bin/python3 -I {self.releases}/current/scripts/telegram_relay.py {relay} '
            f'{d}/said\nRestart=on-failure\n')

    def files(self):
        found = [*self.units.glob('daimon-*.service'), *(f for n in self.NAMES for f in self.dir(n).glob('*.json'))]
        return {f: (f.read_text(), f.stat().st_mode) for f in found}

    def systemd(self, *args):
        done = self.host.systemctl(*args)
        self.assertEqual(done.returncode, 0, done.stderr)
        return done.stdout.strip()

    def topics(self, *args, release='two', code=0):
        done = subprocess.run(['/usr/bin/python3', '-I', self.releases / release / 'scripts/core_topics.py', *args],
                              env=self.host.env, capture_output=True, text=True, timeout=120)
        self.assertEqual(done.returncode, code, done.stdout + done.stderr)
        return done.stdout + done.stderr

    def dir(self, name):
        return self.home / f'.local/state/daimon-{name}'

    def pid(self, name):
        return int(self.systemd('show', '-p', 'MainPID', '--value', f'daimon-{name}'))

    def at(self, pid):
        """The release a process runs from."""
        try:
            path = pathlib.Path(os.readlink(f'/proc/{pid}/exe'))
        except OSError:
            return None
        return path.relative_to(self.releases).parts[0] if path.is_relative_to(self.releases) else None

    def runs(self, name):
        return self.at(self.pid(name))

    def ask(self, name, path):
        status = json.loads((self.dir(name) / 'entry.json').read_text())['status']
        try:
            with urllib.request.urlopen(f'http://{status}{path}', timeout=5) as r:
                return json.load(r)
        except OSError:
            return None

    def busy(self, name, yes=True):
        flag = self.dir(name) / 'core/busy'
        flag.touch() if yes else flag.unlink()

    def native(self, name):
        """The harness process of a Topic: entry -> adapter -> harness."""
        def below(pid):
            done = subprocess.run(['pgrep', '-P', str(pid)], capture_output=True, text=True).stdout.split()
            return [int(p) for p in done]
        return wait('the harness', lambda: next((c for a in below(self.pid(name)) for c in below(a)), None))

    def all_on(self, release, names=NAMES, seconds=40):
        try:
            wait(f'{names} on {release}', lambda: all(self.runs(n) == release for n in names), seconds)
        except AssertionError as e:
            tool = next(self.releases.glob('*/scripts/core_topics.py'))
            said = subprocess.run(['/usr/bin/python3', '-I', tool, 'status'], env=self.host.env, capture_output=True,
                                  text=True)
            units = self.host.systemctl('status', '--no-pager', '--full', '--lines=30', 'daimon-*')
            raise AssertionError(f'{e}\n{said.stdout}{said.stderr}\n{units.stdout}') from None

    def settled(self, release='two', code=0):
        wait('every crossing to end', lambda: 'active' not in self.host.systemctl(
            'list-units', '--plain', '--no-legend', 'daimon-core-cross:*').stdout)
        return self.topics('status', release=release, code=code)

    # ---- the tests

    def test_one_command_moves_every_topic_and_one_moves_them_back(self):
        self.assertIn('every Topic can run it', self.topics('check', 'two'))
        self.assertEqual(self.files(), self.before)
        self.topics('update', 'two')
        self.all_on('two')
        self.settled()
        for path, (text, mode) in self.files().items():
            self.assertNotIn(f'{self.releases}/one', text, path)
            if path in self.before:
                self.assertEqual(mode, self.before[path][1], path)
        self.assertIn(f'ExecStart=/usr/bin/python3 -I {self.releases}/current/scripts/core_topics.py start '
                      '%h/.local/state/daimon-alpha/entry.json', (self.units / 'daimon-alpha.service').read_text())
        pids = [self.pid(n) for n in self.NAMES]
        self.topics('update', 'two')
        self.assertEqual(pids, [self.pid(n) for n in self.NAMES], 'an update that is done restarts nothing')
        self.topics('rollback')
        self.all_on('one')
        self.settled()
        self.assertEqual(self.files(), self.before)
        self.assertIn('no update to go back from', self.topics('rollback', code=1))

    def test_a_busy_topic_is_never_cut_and_holds_nobody_back(self):
        self.busy('beta')
        was = self.pid('beta')
        self.topics('update', 'two')
        self.all_on('two', ('alpha', 'gamma-two'))
        said = self.topics('status', code=3)
        self.assertIn('beta: runs one, not two; waits for: 1 turn(s) in flight', said)
        self.assertEqual(self.pid('beta'), was)
        self.busy('beta', False)
        self.all_on('two')
        self.settled()

    def test_a_goal_that_chains_turns_rests_for_the_update_and_no_longer(self):
        goal, rest = self.dir('beta') / 'core/goal', self.dir('beta') / 'core/goal-rest.json'
        goal.touch()
        self.busy('beta')  # a turn that runs is waited for, whatever its goal does next
        self.topics('update', 'two')
        self.all_on('two', ('alpha', 'gamma-two'))
        self.assertIn('beta: runs one, not two; waits for: 1 turn(s) in flight; goal chains turns',
                      self.topics('status', code=3))
        asked = json.loads(wait('the request', lambda: rest.exists() and rest.read_text()))
        self.assertIn('an update to two waits', asked['why'])
        self.assertLess(asked['until_ms'] / 1000 - time.time(), 31)
        self.busy('beta', False)
        self.all_on('two')
        wait('its end', lambda: not rest.exists())
        self.assertFalse((self.dir('alpha') / 'core/goal-rest.json').exists())
        self.settled()

    def test_an_old_entry_starts_its_own_releases_adapter_after_the_switch(self):
        self.topics('update', 'two')
        self.all_on('two')
        self.settled()
        self.release('three')
        self.busy('alpha')
        self.topics('update', 'three', release='three')
        self.all_on('three', ('beta', 'gamma-two'))
        self.assertEqual(os.readlink(self.releases / 'current'), 'three')
        late = self.ask('alpha', '/spawn')['pid']
        wait('the late adapter', lambda: self.at(late))
        args = pathlib.Path(f'/proc/{late}/cmdline').read_bytes().decode().split('\0')
        self.assertEqual((self.runs('alpha'), self.at(late)), ('two', 'two'))
        servers = pathlib.Path(args[args.index('--mcp-servers') + 1]).read_text()
        self.assertIn(f'{self.releases}/two/scripts/tool.py', servers)
        self.assertNotIn('current', servers)
        self.busy('alpha', False)
        self.all_on('three')

    def test_an_entry_that_reads_current_at_run_time_is_refused(self):
        entry = self.dir('beta') / 'entry.json'
        entry.write_text(entry.read_text().replace(f'{self.releases}/one/', f'{self.releases}/current/'))
        said = self.topics('update', 'two', code=1)
        self.assertIn('beta: its running entry (one) starts its adapters through `current`', said)
        self.assertEqual(os.readlink(self.releases / 'current'), 'one')

    def test_one_topic_that_cannot_run_it_changes_nothing_for_any(self):
        def refused(why):
            self.assertIn(why, self.topics('update', 'two', code=1))
            self.assertEqual(self.files(), self.before)
            self.assertEqual(os.readlink(self.releases / 'current'), 'one')
            self.assertTrue(all(self.runs(n) == 'one' for n in self.NAMES))
        (self.releases / 'two/refuse').touch()
        refused('the claude adapter refuses its configuration: refused by the test')
        (self.releases / 'two/refuse').unlink()
        (self.releases / 'two/store-form').write_text('0')
        refused('store-form is not the file release.sha256 names')
        self.seal('two')
        refused('store of a later release')
        (self.releases / 'two/store-form').write_text('1')
        (self.releases / 'two/scripts/tool.py').unlink()
        self.seal('two')
        refused('names a file two does not have')
        (self.releases / 'two/release.sha256').unlink()
        refused('no readable release.sha256')

    def test_a_topic_that_does_not_open_returns_all_and_says_so(self):
        (self.releases / 'two/shut-beta').touch()
        self.busy('gamma-two')
        self.topics('update', 'two')
        said = wait('the failure said in the Topic', lambda: (self.dir('beta') / 'said').exists()
                    and (self.dir('beta') / 'said').read_text())
        said = json.loads(said)
        self.assertEqual((said['chat_id'], said['message_thread_id']), (7, 2))
        self.assertIn('beta did not open on two (it is not open). Every Topic goes back to one', said['text'])
        self.all_on('one')
        self.busy('gamma-two', False)
        self.assertIn('the update to two was returned: beta did not open on it', self.settled(code=1))
        self.assertEqual(self.files(), self.before)
        self.assertIn('beta: FAILED on two', (self.releases / 'deploy-log.txt').read_text())
        (self.releases / 'two/shut-beta').unlink()
        self.topics('update', 'two')
        self.all_on('two')
        self.settled()

    def test_a_topic_that_crashes_on_the_new_release_returns_all(self):
        (self.releases / 'two/crash-alpha').touch()
        self.topics('update', 'two')
        wait('the return', lambda: os.readlink(self.releases / 'current') == 'one')
        self.all_on('one')
        self.settled(code=1)

    def test_a_release_that_wrote_the_store_is_not_left_for_one_that_cannot_read_it(self):
        self.release('three', form=2)
        self.topics('update', 'three', release='three')
        self.all_on('three')
        self.settled('three')
        written = self.files()
        said = self.topics('rollback', release='three', code=1)
        self.assertIn('alpha: the entry refuses its configuration or its store: store of a later release', said)
        self.assertEqual((self.files(), os.readlink(self.releases / 'current')), (written, 'three'))

    def test_a_setting_for_all_has_one_source_and_goes_with_the_release(self):
        common = self.root / 'common.json'
        common.write_text(json.dumps({'entry': {'doctrine': '/doctrine.md'}, 'mcp_servers': [
            {'name': 'curate', 'command': '/x', 'args': [f'{self.releases}/current/scripts/tool.py']},
            {'name': 'other', 'command': '/x', 'harnesses': ['codex']}]}))
        self.assertIn('unknown field', self.topics('check', 'two', '--common', common, code=1))
        self.release('three', keys=['doctrine'])
        self.topics('update', 'three', '--common', common, release='three')
        self.all_on('three')
        self.settled('three')
        for name in self.NAMES:
            run = self.dir(name) / 'run'
            self.assertEqual(json.loads((run / 'entry.json').read_text())['doctrine'], '/doctrine.md')
            servers = json.loads((run / 'mcp-claude.json').read_text())['servers']
            self.assertEqual([s['name'] for s in servers], ['tool', 'curate'])
            self.assertEqual(servers[1]['args'], [f'{self.releases}/three/scripts/tool.py'])
            self.assertNotIn('doctrine', (self.dir(name) / 'entry.json').read_text())
        # The same release with other settings is an update too, and its rollback restores them.
        common.write_text(json.dumps({'entry': {'doctrine': '/doctrine-2.md'}}))
        self.topics('update', 'three', '--common', common, release='three')
        self.settled('three')
        one = self.dir('beta') / 'run/entry.json'
        self.assertEqual(json.loads(one.read_text())['doctrine'], '/doctrine-2.md')
        self.topics('rollback', release='three')
        self.settled('three')
        self.assertEqual(json.loads(one.read_text())['doctrine'], '/doctrine.md')
        # A Topic never says it differently.
        entry = self.dir('beta') / 'entry.json'
        entry.write_text(json.dumps({**json.loads(entry.read_text()), 'doctrine': '/mine.md'}))
        self.assertIn('beta: `doctrine` is in', self.topics('check', 'three', release='three', code=1))

    def test_an_update_typed_inside_a_topic_outlives_its_restart(self):
        # As a harness runs it: a command below alpha's harness, in alpha's own unit. It is work while it runs.
        (self.root / 'harness.py').write_text(
            'import pathlib, subprocess, time\n'
            f'go, tool = pathlib.Path({str(self.root / "go")!r}), {str(self.releases / "two/scripts/core_topics.py")!r}\n'
            'while not go.exists(): time.sleep(0.1)\n'
            'go.unlink()\n'
            'subprocess.run(["/bin/sh", "-c", f"/usr/bin/python3 -I {tool} update two; sleep 3; touch {go}.over"])\n'
            'time.sleep(3600)\n')
        self.systemd('restart', 'daimon-alpha')
        wait('alpha', lambda: self.ask('alpha', '/v1/health'))
        (self.root / 'go').touch()
        self.all_on('two', ('beta', 'gamma-two'))
        if not (self.root / 'go.over').exists():
            self.assertEqual(self.runs('alpha'), 'one', 'cut while its own command ran')
        self.all_on('two')
        self.assertTrue((self.root / 'go.over').exists(), 'the command was cut')
        self.settled()

    def test_native_work_holds_the_restart(self):
        self.topics('update', 'two')
        self.all_on('two')
        self.settled()
        self.release('three')
        self.harness_with_work()
        self.topics('update', 'three', release='three')
        self.all_on('three', ('beta', 'gamma-two'))

        def waits():
            return self.topics('status', release='three', code=3).split('alpha: ')[1].split('\n')[0]
        said = waits()
        for part in (f'sleep {SLEEPS[1]}', f'sleep {SLEEPS[2]}', 'subagent a1 works', 'Codex thread'):
            self.assertIn(part, said)
        for part in (f'sleep {SLEEPS[3]}', f'sleep {SLEEPS[4]}', 'subagent a2', 'subagent a3', 'subagent a4'):
            self.assertNotIn(part, said, 'counted what is no work')
        subprocess.run(['pkill', '-f', f'^/usr/bin/sleep ({SLEEPS[1]}|{SLEEPS[2]})$'], check=True)
        self.assertNotIn('sleep', waits())
        self.agent('a1', self.assistant('end_turn', 9))
        self.assertNotIn('subagent', waits())
        self.assertEqual(self.runs('alpha'), 'two')
        with open(self.root / 'rollout-x.jsonl', 'a') as f:
            f.write('{"type":"event_msg","payload":{"type":"task_complete"}}\n')
        self.all_on('three')

    def said(self, name, *rows):
        """Adds rows to the transcript of a Topic's own session, written now unless they say when."""
        file = self.root / f'claude-{name}/projects/w/sid.jsonl'
        file.parent.mkdir(parents=True, exist_ok=True)
        with open(file, 'a') as f:
            f.writelines(json.dumps({'timestamp': stamp(), **r}) + '\n' for r in rows)

    def test_a_turn_the_harness_opened_by_itself_holds_the_restart(self):
        # /v1/observe lists every turn finished: Claude opened this one at the end of its background work.
        self.said('alpha', FINAL, NOTICE)
        self.said('beta', {**NOTICE, 'timestamp': stamp(3600)})  # cut with an earlier process: it holds nothing
        self.topics('update', 'two')
        self.all_on('two', ('beta', 'gamma-two'))

        def held():
            self.assertIn('alpha: runs one, not two; waits for: a turn its harness opened by itself (last message 0 min',
                          self.topics('status', code=3))
            self.assertTrue((self.dir('alpha') / 'core/goal-rest.json').exists(), 'its goal would go on after it')
        held()
        self.said('alpha', TOOL)  # between two tool calls, with a stop reason that is not the turn's
        time.sleep(8)  # more than two readings
        held()
        self.assertEqual(self.runs('alpha'), 'one', 'the turn was cut')
        self.said('alpha', FINAL)
        self.all_on('two')
        self.settled()

    def test_a_turn_cut_without_a_word_holds_nothing_for_ever(self):
        spec = importlib.util.spec_from_file_location('core_topics', HERE / 'core_topics.py')
        tool = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(tool)
        tool.environ = lambda pid: {'CLAUDE_CONFIG_DIR': str(self.root / 'claude-x')}
        file = self.root / 'claude-x/projects/w/sid.jsonl'

        def work(row, born, turns=0):
            tool.began = lambda pid: time.time() - born
            shutil.rmtree(self.root / 'claude-x', ignore_errors=True)
            self.said('x', row)
            return tool.claude_work(0, ['sid'], turns)
        day = 86400
        self.assertTrue(work({**NOTICE, 'timestamp': stamp(5 * 3600)}, day), 'a long silence is no end')
        self.assertFalse(work({**NOTICE, 'timestamp': stamp(7 * 3600)}, day), 'held for ever')
        self.assertFalse(work({**NOTICE, 'timestamp': stamp(60)}, 30), 'of an earlier process')
        self.assertFalse(work(NOTICE, day, turns=1), "the core's turn counted twice")
        interrupted = {'type': 'user', 'message': {'content': [{'type': 'text', 'text': '[Request interrupted by user]'}]}}
        for end in (FINAL, interrupted, {'type': 'assistant', 'isApiErrorMessage': True,
                                         'message': {'stop_reason': 'stop_sequence', 'content': []}}):
            self.assertFalse(work(end, day), end)
        file.write_text('half a line')
        self.assertTrue(tool.claude_work(0, ['sid'], 0), 'what cannot be read counts')

        # Codex: the session's own thread, whoever began its turn; one of an earlier process ended with it.
        rollout = self.root / 'rollout-main.jsonl'
        rollout.write_text(json.dumps({'timestamp': stamp(60), 'type': 'event_msg', 'payload': {'type': 'task_started'}},
                                      separators=(',', ':')) + '\n')
        with open(rollout):
            self.assertTrue(tool.codex_threads(os.getpid()))
            tool.began = lambda pid: time.time() - 30
            self.assertFalse(tool.codex_threads(os.getpid()))

    @staticmethod
    def assistant(stop, second):
        return {'type': 'assistant', 'timestamp': f'2026-01-01T00:00:0{second}Z', 'message': {'stop_reason': stop}}

    def agent(self, name, *rows):
        file = self.root / f'claude-alpha/projects/w/sid/subagents/agent-{name}.jsonl'
        file.parent.mkdir(parents=True, exist_ok=True)
        with open(file, 'a') as f:
            f.writelines(json.dumps(r) + '\n' for r in rows)

    def harness_with_work(self):
        """alpha's harness, supervised, with an MCP server, a command, one it detached, subagents and a thread."""
        codex = self.root / 'codex'
        codex.mkdir()
        (codex / 'config.toml').write_text(
            f'[mcp_servers.own]\ncommand = "/usr/bin/sleep"\nargs = ["{SLEEPS[4]}"]\n')
        (self.root / 'rollout-x.jsonl').write_text('{"type":"event_msg","payload":{"type":"task_started"}}\n')
        adapter = self.releases / 'two/bin/daimon-fake-adapter'
        program = self.root / 'codex-bin/codex'
        program.parent.mkdir()
        shutil.copy2(PYTHON, program)
        (self.root / 'harness.py').write_text(
            'import subprocess, time\n'
            f'rollout = open({str(self.root / "rollout-x.jsonl")!r})\n'
            f'subprocess.Popen([{str(adapter)!r}, "--mcp-exec", "/usr/bin/sleep", "{SLEEPS[3]}"])\n'
            f'subprocess.Popen(["/usr/bin/sleep", "{SLEEPS[4]}"])\n'
            f'subprocess.Popen(["/usr/bin/sleep", "{SLEEPS[1]}"])\n'
            f'subprocess.run(["/bin/sh", "-c", "/usr/bin/setsid /usr/bin/sleep {SLEEPS[2]} & :"])\n'
            'time.sleep(3600)\n')
        entry = self.dir('alpha') / 'entry.json'
        config = json.loads(entry.read_text())
        config['adapter']['args'] = ['--native', f'{self.releases}/current/bin/daimon-fake-adapter', '--native-arg',
                                     '--supervise', '--native-arg', str(program), '--native-arg',
                                     str(self.root / 'harness.py')]
        entry.write_text(json.dumps(config))
        self.topics('update', 'two')  # a Topic's own edit is checked and applied by the same command
        self.settled()
        self.addCleanup(subprocess.run, ['pkill', '-f', f'^/usr/bin/sleep ({"|".join(SLEEPS)})$'])
        self.agent('a1', self.assistant('tool_use', 1))
        self.agent('a2', self.assistant('end_turn', 1))
        self.agent('a3', self.assistant('tool_use', 1))  # stopped: the session's transcript says so
        self.agent('a4', self.assistant('tool_use', 1))
        old = self.root / 'claude-alpha/projects/w/sid/subagents/agent-a4.jsonl'
        os.utime(old, (1, 1))  # of an earlier process
        (self.root / 'claude-alpha/projects/w/sid.jsonl').write_text(json.dumps({
            'type': 'user', 'timestamp': '2026-01-01T00:00:02Z', 'message': {'content':
             '<task-notification><task-id>a3</task-id><status>killed</status></task-notification>'}}) + '\n')

    def test_an_update_cut_half_way_is_put_back_first(self):
        self.busy('alpha'), self.busy('beta'), self.busy('gamma-two')
        self.topics('update', 'two')
        record = next((self.home / '.local/state/daimon-core-topics/updates').glob('*/record.json'))
        record.write_text(json.dumps({**json.loads(record.read_text()), 'done': False}))
        (self.units / 'daimon-beta.service').write_text(self.before[self.units / 'daimon-beta.service'][0])
        self.assertIn('cut half way', self.topics('status', code=1))
        self.topics('resume')
        self.assertEqual(self.files(), self.before)
        self.assertEqual(os.readlink(self.releases / 'current'), 'one')
        for name in self.NAMES:
            self.busy(name, False)
        self.settled()
        self.all_on('one')

    def test_a_crossing_cut_between_stop_and_start_is_resumed(self):
        self.busy('beta')
        self.topics('update', 'two')
        self.all_on('two', ('alpha', 'gamma-two'))
        self.systemd('stop', 'daimon-core-cross:beta:*')
        self.assertIn('NO crossing runs: `resume` starts it', self.topics('status', code=1))
        self.systemd('stop', 'daimon-beta')
        (self.dir('beta') / '.crossing').write_text('{"open": true, "healthy": true}')
        self.assertIn('NO crossing runs', self.topics('status', code=1))
        self.busy('beta', False)
        self.topics('resume')
        self.all_on('two')
        self.settled()

    def test_a_manager_that_does_not_have_the_topics_changes_nothing(self):
        with tempfile.TemporaryDirectory() as empty:
            self.host.env['XDG_RUNTIME_DIR'] = empty
            said = self.topics('update', 'two', code=1)
            self.host.env['XDG_RUNTIME_DIR'] = str(self.host.run)
        self.assertIn('alpha: this user manager does not have daimon-alpha.service', said)
        self.assertEqual((self.files(), os.readlink(self.releases / 'current')), (self.before, 'one'))

    def test_a_topic_its_owner_stopped_stays_stopped(self):
        self.systemd('stop', 'daimon-beta')
        self.topics('update', 'two')
        self.all_on('two', ('alpha', 'gamma-two'))
        self.settled()
        self.assertEqual(self.pid('beta'), 0)
        self.assertIn('beta: stopped; it starts on two', self.topics('status'))
        self.systemd('start', 'daimon-beta')
        self.all_on('two')

    def test_an_edit_after_the_update_is_kept_by_the_rollback(self):
        self.topics('update', 'two')
        self.all_on('two')
        self.settled()
        entry = self.dir('beta') / 'entry.json'
        edited = entry.read_text() + '\n'
        entry.write_text(edited)
        self.topics('rollback')
        self.assertEqual(entry.read_text(), self.before[entry][0])
        kept = list((self.home / '.local/state/daimon-core-topics/updates').glob('*/*.edited'))
        self.assertEqual([k.read_text() for k in kept], [edited])

    def test_an_old_entry_that_crashes_while_it_waits_comes_back_on_the_new_release(self):
        self.busy('beta')
        self.topics('update', 'two')
        os.kill(self.pid('beta'), signal.SIGKILL)
        self.all_on('two')
        self.busy('beta', False)
        self.settled()

    def test_a_topic_that_fails_on_both_releases_stops_there_and_says_so(self):
        (self.releases / 'two/shut-beta').touch()
        self.busy('beta')
        self.topics('update', 'two')
        self.all_on('two', ('alpha', 'gamma-two'))
        (self.releases / 'one/shut-beta').touch()
        self.busy('beta', False)
        wait('both said', lambda: 'It needs a person' in ((self.dir('beta') / 'said').read_text()
             if (self.dir('beta') / 'said').exists() else ''))
        self.all_on('one')
        wait('its end', lambda: 'NOT open and healthy' in subprocess.run(
            ['/usr/bin/python3', '-I', self.releases / 'two/scripts/core_topics.py', 'status'], env=self.host.env,
            capture_output=True, text=True).stdout)
        (self.releases / 'one/shut-beta').unlink()
        self.systemd('restart', 'daimon-beta')
        wait('beta', lambda: self.ask('beta', '/v1/health'))
        self.assertNotIn('NOT open', self.settled(code=1))


if __name__ == '__main__':
    unittest.main()
