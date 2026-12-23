#!/usr/bin/env python3
"""scripts/core/core_topics.py with the production entry on a real systemd: a
private user manager with its own home, units, releases and two topics (the
reference and the Codex adapter), each behind its relay. Nothing of the host's
own units, configuration or releases is read or written.

T1. `update` checks both topics and names the release in `current`; each
    crosses by itself at rest, a turn and work in the background are not cut
    and `status` names them meanwhile; `rollback` comes back.
T2. nothing changes when one topic cannot run the release, when a unit would
    not follow it, could cut a turn, would not start again after status 75 or
    has no start limit that ends (also when that changed during the check),
    or when a file of either release is not what it was.
T3. a release whose entry does not even run is left with one `rollback`, which
    starts the topics that systemd had given up; so is one whose files are
    gone, or whose adapter does not start any more.
T6. a topic where the release does not start is started again by its unit on
    the one before, and `status` says why; the others cross. `update` with the
    same release has it try again. Where neither starts, its unit is `failed`,
    `status` says that, and one `update` or `rollback` starts it again.
T7. one topic stays busy while the other crossed: `rollback` puts all on one
    release again without touching it, its turn still the same; or a person
    stops that turn and it crosses by itself, stopped until `/resume`.
T5. an installation with releases of its own, or out of use, is not part of it;
    going back, none of another root is, and one of this root that would not
    start again still refuses it.
T4. `status` counts a topic as there only when its entry answers so.

usage: topics_update.py <daimon-test-entry> <daimon-reference-adapter>
needs systemd, and a user manager or passwordless sudo
"""
import contextlib
import hashlib
import json
import os
import pathlib
import socket
import subprocess
import signal
import tempfile
import threading
import time

from topics_follow import Topic, run, wait

SCRIPT = pathlib.Path(__file__).resolve().parents[2] / 'scripts/core/core_topics.py'


class Manager:
    """A private systemd user manager, in a unit of its own of the real one."""

    def __init__(self, root):
        self.home, self.run = root / 'home', root / 'run'
        (self.home / '.config/systemd/user').mkdir(parents=True)
        self.run.mkdir(mode=0o700)
        self.env = {'PATH': '/usr/bin:/bin', 'HOME': str(self.home), 'XDG_RUNTIME_DIR': str(self.run)}
        self.unit = f'core-topics-test-{os.getpid()}-{time.time_ns()}'
        self.real = {**os.environ, 'XDG_RUNTIME_DIR': f'/run/user/{os.getuid()}'}
        self.real.pop('DBUS_SESSION_BUS_ADDRESS', None)
        there = subprocess.run(['systemctl', '--user', 'show', '-p', 'Version'], env=self.real, capture_output=True)
        self.tool = (['systemd-run', '--user'], ['systemctl', '--user']) if there.returncode == 0 else (
            ['sudo', '-n', 'systemd-run', f'--uid={os.getuid()}', f'--gid={os.getgid()}'], ['sudo', '-n', 'systemctl'])
        subprocess.run([*self.tool[0], '--quiet', f'--unit={self.unit}', '--property=Delegate=yes', '--', '/usr/bin/env',
                        '-i', *(f'{k}={v}' for k, v in self.env.items()), '/usr/lib/systemd/systemd', '--user',
                        '--unit=basic.target'], check=True, env=self.real)
        wait('the private manager', lambda: self.ctl('is-system-running', ok=False) in ('running', 'degraded'))

    def ctl(self, *args, ok=True):
        ran = subprocess.run(['systemctl', '--user', *args], env=self.env, capture_output=True, text=True)
        assert not ok or ran.returncode == 0, ran.stderr
        return ran.stdout.strip()

    def close(self):
        subprocess.run([*self.tool[1], 'stop', self.unit], env=self.real, check=True)


class Unit(Topic):
    """A topic that a systemd unit starts, on releases it shares."""

    def __init__(self, host, name, thread, harness, servers=None):
        self.host, self.unit_name = host, f'daimon-{name}.service'
        super().__init__(harness, servers)
        self.thread, self.key = thread, f'-1001:{thread}'

    def adapter(self, root):
        (root / 'releases').symlink_to(self.host.releases)
        out = super().adapter(self.host.root)
        return out

    def release(self, name):
        pass  # the host made them

    def name(self, release):
        pass

    def path(self):
        return self.host.manager.home / '.config/systemd/user' / self.unit_name

    def install(self, start='current', kill='process', restart='on-failure', limit='', **service):
        self.path().write_text(
            f'[Unit]\n{limit}\n[Service]\nExecStart={self.host.releases}/{start}/bin/daimon-entry {self.root}/entry.json\n'
            f'Restart={restart}\nKillMode={kill}\n' + ''.join(f'{k}={v}\n' for k, v in service.items()))
        self.host.manager.ctl('daemon-reload')

    def start(self, program=None):
        self.install()
        self.host.manager.ctl('start', self.unit_name)
        wait('the entry', self.ready)

    def main_pid(self):
        return int(self.host.manager.ctl('show', '-p', 'MainPID', '--value', self.unit_name))


class Host:
    def __init__(self, root):
        self.root, self.releases = root, root / 'releases'
        for name in ('one', 'two'):
            self.release(name)
        (self.releases / 'current').symlink_to('one')
        self.manager = Manager(root)

    def release(self, name, entry=None, without=()):
        made = Topic('reference')
        made.root = self.root
        made.release(name)
        base = self.releases / name
        made.harness, made.root = 'codex', self.root / 'more'
        made.release(name)
        for b in (made.root / 'releases' / name / 'bin').iterdir():
            if not (base / 'bin' / b.name).exists():
                b.rename(base / 'bin' / b.name)
        if entry:
            (base / 'bin/daimon-entry').rename(base / 'bin/real-entry')
            (base / 'bin/daimon-entry').write_text(entry)
            (base / 'bin/daimon-entry').chmod(0o755)
        for b in without:
            (base / 'bin' / b).unlink()
        (base / 'scripts/core_topics.py').write_text(SCRIPT.read_text())
        files = [f for f in sorted(base.rglob('*')) if f.is_file()]
        (base / 'release.sha256').write_text(''.join(
            f'{hashlib.sha256(f.read_bytes()).hexdigest()}  {f.relative_to(base)}\n' for f in files))

    def topics(self, *args, code=0):
        ran = subprocess.run(['/usr/bin/python3', '-I', self.releases / 'one/scripts/core_topics.py', *args],
                             env=self.manager.env, capture_output=True, text=True, timeout=120)
        assert ran.returncode == code, (args, ran.returncode, ran.stdout + ran.stderr)
        return ran.stdout + ran.stderr

    def current(self):
        return os.readlink(self.releases / 'current')


def servers(current):
    return [{'name': 'tool', 'command': '/usr/bin/python3', 'args': [str(current / 'scripts/server.py')]}]


@contextlib.contextmanager
def host():
    with tempfile.TemporaryDirectory(prefix='topics-', ignore_cleanup_errors=True) as root:
        h = Host(pathlib.Path(root))
        try:
            with Unit(h, 'alpha', 8, 'reference') as a, Unit(h, 'beta-two', 9, 'codex', servers) as b:
                yield h, a, b
        finally:
            h.manager.close()


def one_act():
    with host() as (h, a, b):
        assert h.topics('status') == 'current: one\n  alpha: one (reference)\n  beta-two: one (codex)\n'
        before = a.main_pid(), b.main_pid()
        a.say('Long work [fixture:slow=6000]')
        b.say('Leave it [fixture:background=7000]')
        wait('the turn', lambda: [t for t in a.observe()['turns'] if not t['result']])
        wait('the answer', lambda: b.texts('Leave it'))
        assert 'alpha: ok' in h.topics('check', 'two') and h.current() == 'one'
        h.topics('update', 'two')
        assert h.current() == 'two' and (a.main_pid(), b.main_pid()) == before
        a.held('turn')
        b.held('sleep 600')
        said = h.topics('status', code=3)
        assert 'alpha: one (reference)  a turn runs' in said and 'beta-two: one (codex)  in the background: sleep 600 (for ' in said, said
        a.crossed('two')
        b.crossed('two')
        a.answered('Long work')
        assert h.topics('status') == 'current: two\n  alpha: two (reference)\n  beta-two: two (codex)\n'
        assert a.main_pid() != before[0] and b.main_pid() != before[1]
        h.topics('rollback')
        assert h.current() == 'one'
        for x in (a, b):
            x.crossed('one')
            x.say('Back again')
            wait('the answer', lambda x=x: x.texts('Back again'))
        kept = [(r['from'], r['to']) for r in json.loads((h.releases / 'updates.json').read_text())]
        assert kept == [('one', 'two'), ('two', 'one')], kept


def nothing_changes():
    with host() as (h, a, b):
        before = a.main_pid(), b.main_pid()

        def refused(release, *words):
            said = h.topics('update', release, code=1)
            assert all(w in said for w in ('nothing was changed', *words)), said
            assert h.current() == 'one' and (a.main_pid(), b.main_pid()) == before
            assert not (h.releases / 'updates.json').exists()

        h.release('lacks', without=['daimon-codex-adapter'])
        refused('lacks', 'alpha: ok', 'beta-two: lacks: ', 'daimon-codex-adapter')
        h.release('old', entry='#!/bin/sh\necho bad config >&2\nexit 2\n')
        refused('old', 'alpha: old cannot check it')
        b.install(kill='control-group')
        refused('two', 'beta-two: KillMode=control-group')
        b.install(start='one')
        refused('two', 'beta-two: its unit does not start')
        for words, how in {
                'Restart=no': {'restart': 'no'},
                'RestartPreventExitStatus=75': {'RestartPreventExitStatus': '3 75'},
                'RestartPreventExitStatus=1': {'RestartPreventExitStatus': 1},
                'SuccessExitStatus=75': {'SuccessExitStatus': 75},
                'it has no start limit': {'limit': 'StartLimitIntervalSec=0'},
                'do not fit in StartLimitIntervalSec=10s': {'RestartSec': 5},
                'StartLimitIntervalSec=infinity': {'limit': 'StartLimitIntervalSec=infinity'}}.items():
            b.install(**how)
            refused('two', 'beta-two: ', words.split('=')[0], words.split('=')[-1])
        b.install()
        # The unit changes while it is checked.
        h.release('late', entry=f'#!/bin/sh\n[ "$1" = check ] && sed -i s/^Restart=.*/Restart=no/ {b.path()} && '
                                f'systemctl --user daemon-reload\nexec {h.releases}/late/bin/real-entry "$@"\n')
        refused('late', 'beta-two: ok', 'beta-two: Restart=no')
        b.install()
        # The way back is part of the check.
        edited = h.releases / 'one/scripts/server.py'
        text = edited.read_text()
        edited.write_text(text + '\n')
        refused('two', 'one: scripts/server.py is not the file')
        edited.write_text(text)
        assert 'is not a release' in h.topics('update', 'current', code=1)
        assert 'no update to one is on record' in h.topics('rollback', code=1)
        assert h.topics('status') == 'current: one\n  alpha: one (reference)\n  beta-two: one (codex)\n'


def comes_back():
    with host() as (h, a, b):
        a.say('Hello')
        wait('the answer', lambda: a.texts('Hello'))
        h.release('bad', entry=f'#!/bin/sh\n[ "$1" = check ] || exit 1\nexec {h.releases}/bad/bin/real-entry "$@"\n')
        h.topics('update', 'bad')
        wait('both to fail', lambda: h.topics('status', code=3).count('not running: failed') == 2, 60)
        a.say('Written meanwhile')
        said = h.topics('rollback')
        assert said.count('had failed; started again') == 2, said
        for x in (a, b):
            x.crossed('one')
        wait('the answer', lambda: a.texts('Written meanwhile'))
        a.answered('Hello', 'Written meanwhile')
        # The release that runs loses its files, and one topic its worker.
        h.topics('update', 'two')
        for x in (a, b):
            x.crossed('two')
        a.say('Hello again')
        wait('the answer', lambda: a.texts('Hello again'))
        for gone in ('daimon-entry', 'daimon-reference-adapter', 'daimon-codex-adapter'):
            (h.releases / 'two/bin' / gone).unlink()
        workers = [p for p in pathlib.Path('/proc').glob('[0-9]*') if str(a.root) in cmdline(p) and 'reference-adapter' in cmdline(p)]
        assert workers, 'no worker of alpha'
        for p in workers:
            os.kill(int(p.name), signal.SIGKILL)
        a.say('Nobody to answer')
        assert 'nothing was changed' in h.topics('update', 'one', code=1)
        h.topics('rollback')
        for x in (a, b):
            x.crossed('one')
        wait('the answer', lambda: a.texts('Nobody to answer'))
        assert h.topics('status') == 'current: one\n  alpha: one (reference)\n  beta-two: one (codex)\n'


def goes_back():
    with host() as (h, a, b):
        # It could start, and once it does something of its own start fails:
        # for whoever has a `spoil` file, that one time.
        h.release('bad', entry=f'''#!/bin/bash
serve() {{ exec -a "$0" {h.releases}/bad/bin/real-entry "$@"; }}
at=$(dirname "$1")
if [ "$1" != check ]; then echo start >> $at/starts; fi
if [ -e $at/spoil ]; then
  rm $at/spoil; chmod 400 $at/ready.json; (serve "$@"); code=$?; chmod 600 $at/ready.json; exit $code
fi
serve "$@"
''')
        starts = lambda: len((a.root / 'starts').read_text().split())  # noqa: E731
        a.say('Hello')
        wait('the answer', lambda: a.texts('Hello'))
        (a.root / 'spoil').touch()
        h.topics('update', 'bad')
        b.crossed('bad')
        a.held('bad did not start', 'not tried again until')
        said = h.topics('status', code=3)
        assert 'alpha: one (reference)  bad did not start: ' in said and 'beta-two: bad (codex)\n' in said, said
        a.say('Still here')
        wait('the answer', lambda: a.texts('Still here'))
        # Its unit may start it at any time: the same, with no other try.
        before = starts()
        h.manager.ctl('kill', '--signal=KILL', a.unit_name)
        wait('its unit', lambda: starts() == before + 1)
        a.held('bad did not start')
        assert len(a.texts('did not reach this topic')) == 1
        h.topics('update', 'bad')
        a.crossed('bad')
        assert h.topics('status') == 'current: bad\n  alpha: bad (reference)\n  beta-two: bad (codex)\n'
        # Now neither: what both need is gone by the time that the next starts.
        # (All this in less than its start limit's ten seconds is too much.)
        time.sleep(10)
        h.topics('rollback')
        for x in (a, b):
            x.crossed('one')
        secret = a.root / 'secret'
        h.release('worse', entry=f'''#!/bin/bash
serve() {{ exec -a "$0" {h.releases}/worse/bin/real-entry "$@"; }}
if [ "$1 $2" = "check {a.root}/entry.json" ] && [ -e {h.root}/armed ]; then
  {h.releases}/worse/bin/real-entry "$@"; code=$?; mv {secret} {secret}.gone; exit $code
fi
serve "$@"
''')
        a.say('Slow one [fixture:slow=4000]')
        wait('the turn', lambda: [t for t in a.observe()['turns'] if not t['result']])
        h.topics('update', 'worse')
        (h.root / 'armed').touch()
        b.crossed('worse')
        said = wait('its unit to give up', lambda: (lambda s: 'alpha: - ' in s and 'failed' in s and s)(h.topics('status', code=3)), 60)
        assert "worse did not start: the relay's secret" in said and 'one did not start: ' in said, said
        wait('the alert', lambda: a.texts('This topic is down'))
        a.say('Written while it is down')
        os.rename(f'{secret}.gone', secret)
        (h.root / 'armed').unlink()
        assert 'alpha: had failed; started again' in h.topics('update', 'worse')
        a.crossed('worse')
        wait('the answer', lambda: a.texts('Written while it is down'))
        assert len(a.texts('This topic is down')) == 1
        assert h.topics('status') == 'current: worse\n  alpha: worse (reference)\n  beta-two: worse (codex)\n'


def one_stays_busy():
    with host() as (h, a, b):
        before = a.main_pid()
        a.say('Endless [fixture:slow=600000]')
        turn = wait('the turn', lambda: [t for t in a.observe()['turns'] if not t['result']])[0]['id']
        busy = lambda: [t['id'] for t in a.observe()['turns'] if not t['result']] == [turn] and a.main_pid() == before  # noqa: E731
        h.topics('update', 'two')
        b.crossed('two')
        a.held('turn')
        said = h.topics('status', code=3)
        assert 'alpha: one (reference)  a turn runs, since ' in said and 'beta-two: two (codex)\n' in said, said
        # The way back: all on one release again, and the busy one not touched.
        h.topics('rollback')
        b.crossed('one')
        assert h.topics('status') == 'current: one\n  alpha: one (reference)\n  beta-two: one (codex)\n' and busy()
        # The way on: a person ends that work, and it crosses as any other.
        h.topics('update', 'two')
        b.crossed('two')
        assert busy()
        a.say('/stop', control={'command': '/stop', 'args': ''})
        a.crossed('two')
        assert h.topics('status') == 'current: two\n  alpha: two (reference)\n  beta-two: two (codex)\n'
        a.say('Go on')
        time.sleep(2)
        assert not a.texts('Reply: Go on') and a.texts('Stopped.'), 'the Stop did not go with it'
        a.say('/resume', control={'command': '/resume', 'args': ''})
        wait('the answer', lambda: a.texts('Go on'))


def of_others():
    with host() as (h, a, b):
        units, other = h.manager.home / '.config/systemd/user', h.root / 'other'
        (other / 'rel/bin').mkdir(parents=True)
        (other / 'rel/bin/daimon-entry').write_text('#!/bin/sh\nexec sleep 1000\n')
        (other / 'rel/bin/daimon-entry').chmod(0o755)
        units.joinpath('daimon-old.service').write_text(
            f'[Service]\nExecStart={other}/rel/bin/daimon-entry {other}/entry.json\n[Install]\nWantedBy=default.target\n')
        h.manager.ctl('daemon-reload')
        h.topics('update', 'two')  # disabled, not running
        for x in (a, b):
            x.crossed('two')
        assert 'old' not in h.topics('status')
        h.manager.ctl('start', 'daimon-old.service')
        # In use, and nothing says what it follows: not without a person's look.
        assert 'old: its unit does not start' in h.topics('update', 'one', code=1)
        # One of this root that would not come back refuses the way back whole.
        b.install(restart='no')
        said = h.topics('rollback', code=1)
        assert 'beta-two: Restart=no' in said and 'old: its' not in said and h.current() == 'two', said
        b.install()
        said = h.topics('rollback')
        assert 'old: not of this root, left as it is' in said and h.current() == 'one', said
        for x in (a, b):
            x.crossed('one')
        (other / 'current').symlink_to('rel')  # an installation of its own
        h.topics('update', 'two')
        for x in (a, b):
            x.crossed('two')
        assert h.manager.ctl('show', '-p', 'ActiveState', '--value', 'daimon-old.service') == 'active'


def cmdline(process):
    try:
        return (process / 'cmdline').read_bytes().replace(b'\0', b' ').decode(errors='replace')
    except OSError:
        return ''


def there():
    with host() as (h, a, _):
        pid = a.main_pid()
        os.kill(pid, signal.SIGSTOP)
        try:
            said = h.topics('status', code=3)
        finally:
            os.kill(pid, signal.SIGCONT)
        assert 'alpha: one  its entry does not say which release it runs' in said and 'beta-two: one (codex)\n' in said, said
        wait('the entry', lambda: 'alpha: one (reference)' in h.topics('status'))
        # One that dies as it answers says nothing, and hides no other topic.
        with socket.create_server(('127.0.0.1', 0)) as half:
            def answers():
                with contextlib.suppress(OSError):
                    while True:
                        with half.accept()[0] as c:
                            c.recv(4096)
                            c.sendall(b'HTTP/1.1 ')
            threading.Thread(target=answers, daemon=True).start()
            ready = json.loads((a.root / 'ready.json').read_text())
            (a.root / 'ready.json').write_text(json.dumps(dict(ready, status='127.0.0.1:%d' % half.getsockname()[1])))
            said = h.topics('status', code=3)
            (a.root / 'ready.json').write_text(json.dumps(ready))
        assert 'alpha: one  its entry does not say which release it runs' in said and 'beta-two: one (codex)\n' in said, said


if __name__ == '__main__':
    ONLY = os.environ.get('UPDATE_ONLY', '')
    run([c for c in [
         ('T1 one act moves every topic, cuts nothing, and comes back', one_act),
         ('T2 nothing changes when one topic could not follow', nothing_changes),
         ('T3 a release that does not run is left with one rollback', comes_back),
         ('T6 a topic where it does not start goes back by itself, or says that nothing starts', goes_back),
         ('T7 one that stays busy: all come back without it, or its work is ended and it crosses', one_stays_busy),
         ('T4 a topic is there only when its entry says so', there),
         ('T5 an installation of another root is not part of it', of_others)] if c[0].startswith(ONLY)])
