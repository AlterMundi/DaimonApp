#!/usr/bin/env python3
"""A Topic on Antigravity's SDK goes from the earlier release to this one, back
and again to this one (6 -> 7 -> 6 -> 7), by `daimon-release use`, as a unit of
a systemd manager of this test alone (tests/own_manager.py), each release with
its own programs and its own launcher. The earlier one knows neither the
`history` tool nor that Antigravity goes on after a turn. Nothing is prepared
for it, and no setting or file of the Topic changes.

W1. with nothing pending: the same native session all the way, each message
    answered once, and what was said in either release found with `history`.
W2. `use` of the earlier one while a command runs in the background: this one
    does not cross until its model has read of the end, once.
W3. killed while that command runs: the earlier one tells the conversation once
    that it is gone, and this one, back, does not tell it again.
W4. killed while its model reads of the end for longer than a turn may last
    (the commission is marked `stalled`): the earlier one gives the end once,
    and this one, back, does not give it again. The earlier one by itself,
    with no other release, does not see such a native session rest: its turns
    there last until a person's Stop. This one does, and goes on in the same.

usage: wake_crossing.py <daimon-test-entry> <daimon-reference-adapter> OLD_BIN
"""
import contextlib
import json
import os
import pathlib
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.request

sys.path[1:1] = [str(pathlib.Path(__file__).resolve().parents[n]) + d for n, d in ((1, '/core_journeys'), (1, ''))]
import own_manager  # noqa: E402
import routes  # noqa: E402
from harness import FakeBot, run  # noqa: E402
from j_files import BIN, wait  # noqa: E402

OLD = pathlib.Path(sys.argv[3]).resolve()
REPO = pathlib.Path(__file__).resolve().parents[2]
LAUNCHER = ('releases.py', 'start-topic', 'daimon-release')
ROUTE = 'agy-sdk'
QUICK = {'wait_background_grace_ms': 3000}
UNIT = '''[Service]
Environment=DAIMON_CORE_RELEASES={found}
Environment=PATH={path}
ExecStart={python} -I {found}/current/scripts/topic/start-topic judge
Restart=on-failure
RestartSec=2
RestartForceExitStatus=75
SuccessExitStatus=75
KillMode=process
StandardOutput=append:{log}
StandardError=append:{log}
'''


def commit_of(bins):
    done = subprocess.run([str(bins / 'daimon-engine-flag'), 'acceptance'], capture_output=True, text=True, timeout=30, check=True)
    return json.loads(done.stdout)['commit']


def launcher(scripts):
    """What a release starts a Topic with. A file that its launcher brings is there only in the releases that have it."""
    return (*LAUNCHER, *(['bot_message.py'] if 'import bot_message' in scripts('scripts/topic/start-topic') else []))


def package(at, bins, scripts):
    """A release whole enough for `daimon-release use`: its programs, and its launcher (`scripts`: the words of each, by its path)."""
    (at / 'bin').mkdir(parents=True)
    for program in bins.glob('daimon-*'):
        if program.is_file() and not program.suffix:
            shutil.copy(program, at / 'bin')
    (at / 'scripts/topic').mkdir(parents=True)
    names = launcher(scripts)
    for name in names:
        (at / 'scripts/topic' / name).write_text(scripts(f'scripts/topic/{name}'))
    (at / 'v1-acceptance-record.json').write_text(json.dumps({'complete': True, 'commit': commit_of(bins)}))
    sums = subprocess.run(['sha256sum', 'bin/daimon-entry', *(f'scripts/topic/{n}' for n in names)], cwd=at, capture_output=True, text=True, check=True)
    (at / 'release.sha256').write_text(sums.stdout)


def of_commit(path):
    commit = os.environ.get('EARLIER_RELEASE') or commit_of(OLD)
    return subprocess.run(['git', 'show', f'{commit}:{path}'], cwd=REPO, capture_output=True, text=True, check=True).stdout


@contextlib.contextmanager
def topic(**core):
    from j_direct import Node  # here, where the catalog's check reads which entry a case runs
    served = type('Served', (Node,), {'harness': ROUTE, 'adapter': routes.entry_adapter(BIN.resolve(), ROUTE), 'core': core,
                                      'start': lambda _: None})  # its unit starts it
    with tempfile.TemporaryDirectory(prefix='wake-', ignore_cleanup_errors=True) as tmp:
        root, bot = pathlib.Path(tmp), FakeBot()
        node = served(root / 'judge', bot, root / 'flag.sqlite', 8, 'Judge')
        try:
            with Topic(node, root) as it:
                yield it
        finally:
            node.close()
            bot.close()


class Topic:
    def __init__(self, node, root):
        self.node, self.at, self.found = node, node.root, root / 'releases'
        package(self.found / 'later', BIN.resolve(), lambda p: (REPO / p).read_text())
        package(self.found / 'earlier', OLD, of_commit)
        (self.found / 'current').symlink_to('earlier')
        home = pathlib.Path.home()
        self.unit = home / '.config/systemd/user/daimon-judge.service'
        self.unit.parent.mkdir(parents=True, exist_ok=True)
        (home / '.local/state').mkdir(parents=True, exist_ok=True)
        self.state = home / '.local/state/daimon-judge'
        self.state.symlink_to(self.at)
        (self.at / 'entry').mkdir(exist_ok=True)
        (self.at / 'core').symlink_to('entry')
        entry = self.at / 'entry.json'
        value = json.loads(entry.read_text())
        value['adapter'] = json.loads(json.dumps(value['adapter']).replace(f'{BIN.resolve()}/', '{release}/bin/'))
        entry.write_text(json.dumps(value))
        self.unit.write_text(UNIT.format(found=self.found, python=sys.executable, log=self.at / 'entry.log', path=os.environ['PATH']))
        self.whole = self.files()
        self.ctl('daemon-reload')
        self.ctl('start', '--no-block', self.unit.name)

    def __enter__(self):
        return self

    def __exit__(self, kind, *_):
        if kind:
            print((self.at / 'entry.log').read_text()[-3000:], flush=True)
        self.ctl('kill', '--kill-whom=all', '--signal=KILL', self.unit.name)
        self.ctl('stop', self.unit.name)
        self.unit.unlink()
        self.state.unlink()

    @staticmethod
    def ctl(*args):
        assert 'OWN_MANAGER' in os.environ, 'not on the manager of the host'
        return own_manager.ctl(*args).stdout.strip()

    def files(self):
        return [p.read_bytes() for p in (self.at / 'entry.json', self.unit)]

    def kill(self):
        """SIGKILL to the entry that runs. Between two starts a unit says 0, which `kill` takes for the group of this test."""
        pid = wait('its process', lambda: int(self.ctl('show', '-p', 'MainPID', '--value', self.unit.name) or 0), 60)
        assert pid > 1, pid
        os.kill(pid, signal.SIGKILL)

    def use(self, release, by):
        time.sleep(1.1)  # `current` is set at another moment, in seconds
        done = subprocess.run([sys.executable, '-B', str(self.found / by / 'scripts/topic/daimon-release'), 'use', release],
                              capture_output=True, text=True, env={**os.environ, 'DAIMON_CORE_RELEASES': str(self.found)}, timeout=600)
        assert done.returncode == 0 and f'{release} serves now' in done.stdout, done

    def running(self):
        try:
            self.node.status = 'http://' + json.loads((self.at / 'ready.json').read_text())['status']
            with urllib.request.urlopen(self.node.status + '/v1/health', timeout=10) as answer:
                return json.load(answer)['release']['running']
        except (OSError, ValueError, KeyError):
            return None

    def serves(self, release):
        def there():
            with contextlib.suppress(OSError, ValueError):
                return self.running() == release and json.loads((self.at / 'release.json').read_text()).get('opened') == release
        wait(f'{release} serves', there, 120)
        assert self.files() == self.whole, 'its files changed'

    def crosses(self, release, by):
        self.use(release, by)
        self.serves(release)

    def rollback_check(self):
        """What this release says of what it leaves for the earlier one, with nothing of it to be prepared."""
        reads = json.loads(subprocess.run([str(OLD / 'daimon-entry'), 'takes-over', str(self.at / 'entry.json')],
                                          capture_output=True, text=True, timeout=60, check=True).stdout)['state']
        done = subprocess.run([str(BIN / 'daimon-entry'), 'rollback-check', str(self.at / 'entry.json'), '--for', str(reads)],
                              capture_output=True, text=True, timeout=60)
        said = json.loads(done.stdout)
        assert done.returncode == 0 and said['ok'], said

    # What the conversation shows.
    def texts(self):
        return [d['text'] for d in self.node.observe()['deliveries']]

    def answered(self, words, does=''):
        self.node.say(f'{words} [fixture:{does or "reply=about " + words}]')
        wait(f'the answer to {words}', lambda: any(o['text'].startswith(words) and o['outcome'] == 'settled' for o in self.node.observe()['originals']), 60)
        wait('its rest', lambda: not any(t['state'] == 'running' for t in self.node.observe()['turns']), 60)
        return self.texts()

    def session(self):
        [c] = self.node.observe()['conversations']
        return c['native_session']

    def does(self, command, then):
        self.node.say(command, control={'command': command, 'args': ''})
        wait(command, lambda: then(self.node.observe()['conversations'][0]), 60)

    def told(self):
        """The end of the task, as the core gave it to the conversation."""
        return [o['text'] for o in self.node.observe()['originals'] if o['author']['kind'] in ('module', 'core') and 'make work' in o['text']]

    def reports(self):
        return sum('Background report' in t for t in self.texts())

    def tasks(self):
        with contextlib.closing(sqlite3.connect(f'file:{self.at}/entry/core.sqlite?mode=ro', uri=True)) as db:
            found = [json.loads(b) for (b,) in db.execute("SELECT body FROM docs WHERE kind = 'consultation'")]
        return [c['commission'] for c in found if (c.get('commission') or {}).get('task')]


def nothing_pending():
    with topic() as it:
        it.serves('earlier')
        it.answered('The ferry leaves from the pier')
        first = it.session()
        it.crosses('later', by='earlier')
        assert 'The ferry leaves from the pier' in it.answered('Where from', 'history=ferry')[-1]
        it.answered('The balloon is green')
        it.rollback_check()
        it.crosses('earlier', by='later')
        it.answered('The tram is late')
        it.crosses('later', by='earlier')
        for word, words in (('ferry', 'The ferry leaves'), ('balloon', 'The balloon is green'), ('tram', 'The tram is late')):
            assert words in it.answered(f'Look for it, {word}', f'history={word}')[-1], it.texts()[-1]
        assert it.session() == first
        for words in ('The balloon is green', 'The tram is late'):
            assert it.texts().count(f'about {words}') == 1, it.texts()


def runs_behind(it, does):
    it.serves('earlier')
    it.answered('First')
    it.crosses('later', by='earlier')
    it.answered('Work', f'{does},reply=begun')
    wait('it is on record', it.tasks, 20)


def waits_for_it():
    with topic(**QUICK) as it:
        runs_behind(it, 'background=15000')
        it.use('earlier', by='later')
        time.sleep(6)
        assert it.running() == 'later' and not it.reports(), 'it crossed over work that runs'
        it.serves('earlier')
        assert it.reports() == 1 and not it.told(), (it.texts(), it.told())
        it.answered('Second')
        it.crosses('later', by='earlier')
        it.answered('Third')
        time.sleep(5)
        assert it.reports() == 1 and not it.told(), (it.texts(), it.told())


def killed(it, rests=True):
    it.rollback_check()
    it.use('earlier', by='later')
    assert it.running() == 'later'
    it.kill()
    it.serves('earlier')
    wait('its end is told', it.told, 60)
    if rests:
        it.answered('Second')
    else:
        first = it.session()
        it.does('/stop', lambda c: c['stop_state'] == 'stopped')
        it.does('/resume', lambda c: not c['stopped'])
    time.sleep(6)
    assert len(it.told()) == 1, it.told()
    it.crosses('later', by='earlier')
    assert rests or it.session() == first
    it.answered('Third')
    time.sleep(6)
    assert len(it.told()) == 1 and not it.reports(), (it.told(), it.texts())


def killed_while_it_runs():
    with topic(**QUICK) as it:
        runs_behind(it, 'background=600000')
        killed(it)


def killed_while_it_is_read():
    with topic(**QUICK, turn_max_ms=8000) as it:
        runs_behind(it, 'background=1500,wake_slow=600000')
        wait('it stalls', lambda: any((m.get('ended') or {}).get('stalled') for m in it.tasks()), 60)
        assert not it.told()
        killed(it, rests=False)


if __name__ == '__main__':
    own_manager.own()
    run([('W1 6 -> 7 -> 6 -> 7 with nothing pending', nothing_pending),
         ('W2 a way back waits for a command in the background, read of once', waits_for_it),
         ('W3 killed while the command runs: its end is told once, by the earlier release', killed_while_it_runs),
         ('W4 killed while its end is read, and stalled: it is given once, by the earlier release', killed_while_it_is_read)])
