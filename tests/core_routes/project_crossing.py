#!/usr/bin/env python3
"""A Topic with a project and open work goes to the earlier release and comes
back, by `daimon-release use`, as units of a systemd manager of this test alone
(tests/own_manager.py). Each release runs its own launcher: the earlier one's
start-topic, releases.py and daimon-release are those of its commit
(EARLIER_RELEASE, or the one its programs say) or, where OLD_BIN is of a whole
release, that release's. They know nothing of projects.

X1. `use` of the earlier one while a project's commission runs: it is set aside
    before the switch, whoever asked is told, and the earlier one serves. No
    file of the Topic changes. `use` of this one again, with the earlier one's
    launcher: the same project, the same native session and the work done, once.
    Work that is opened after the switch keeps the Topic here, and it says why.
X2. the same on the other harness, with the entry killed before it crosses.
X3. `projects.json` is lost while the store has a project: the entry does not
    open, says why, and is alerted; `use` from the earlier one is refused with
    the same reason and changes nothing. With the file there again it opens by
    itself, and the project is there.

usage: project_crossing.py <daimon-test-entry> <daimon-reference-adapter> OLD_BIN
"""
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
import project_conversations as kept  # noqa: E402
from harness import run  # noqa: E402
from j_files import BIN, wait  # noqa: E402
from project_checks import given  # noqa: E402

OLD = pathlib.Path(sys.argv[3]).resolve()
REPO = pathlib.Path(__file__).resolve().parents[2]
LAUNCHER = ('releases.py', 'start-topic', 'daimon-release')
SETTINGS = {'project': 'beta-net', 'project_conversations': 2, 'project_rest_ms': 600_000}
UNIT = '''[Service]
Environment=DAIMON_CORE_RELEASES={found}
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


def package(at, bins, scripts):
    """A release whole enough for `daimon-release use`: its own programs, and its launcher (`scripts`: the words of each, by its path)."""
    (at / 'bin').mkdir(parents=True)
    for program in bins.glob('daimon-*'):
        if program.is_file() and not program.suffix:
            shutil.copy(program, at / 'bin')
    (at / 'scripts/topic').mkdir(parents=True)
    for name in LAUNCHER:
        (at / 'scripts/topic' / name).write_text(scripts(f'scripts/topic/{name}'))
    (at / 'v1-acceptance-record.json').write_text(json.dumps({'complete': True, 'commit': commit_of(bins)}))
    sums = subprocess.run(['sha256sum', 'bin/daimon-entry', *(f'scripts/topic/{n}' for n in LAUNCHER)], cwd=at, capture_output=True, text=True, check=True)
    (at / 'release.sha256').write_text(sums.stdout)


def earlier(at):
    if (OLD.parent / 'release.sha256').exists():
        shutil.copytree(OLD.parent, at, symlinks=True)
    else:
        commit = os.environ.get('EARLIER_RELEASE') or commit_of(OLD)
        package(at, OLD, lambda p: subprocess.run(['git', 'show', f'{commit}:{p}'], cwd=REPO, capture_output=True, text=True, check=True).stdout)
    assert 'projects.json' not in ''.join((at / 'scripts/topic' / n).read_text() for n in LAUNCHER), 'it knows them: this shows nothing'


class Topic:
    """The conversation of a node, taken from the test that made it, as a Topic of this home: its files, its unit and its two releases."""

    def __init__(self, node, root):
        self.node, self.at, self.found = node, node.root, root / 'releases'
        kept.stop(node)
        package(self.found / 'later', BIN.resolve(), lambda p: (REPO / p).read_text())
        earlier(self.found / 'earlier')
        (self.found / 'current').symlink_to('later')
        home = pathlib.Path.home()
        self.unit = home / '.config/systemd/user/daimon-judge.service'
        self.unit.parent.mkdir(parents=True, exist_ok=True)
        (home / '.local/state').mkdir(parents=True, exist_ok=True)
        self.state = home / '.local/state/daimon-judge'
        self.state.symlink_to(self.at)
        (self.at / 'core').symlink_to('entry')
        self.alerts = root / 'alerts'
        script = root / 'alert.py'
        script.write_text('import json, sys\np = json.load(sys.stdin)\n'
                          f'open({str(self.alerts)!r}, "a").write(json.dumps(p) + "\\n")\n'
                          'print(json.dumps({**{k: p[k] for k in ("schema", "producer_id", "incident_id", "revision")}, "accepted_at": p["updated_at"], "idempotent": False}))\n')
        entry = self.at / 'entry.json'
        value = json.loads(entry.read_text())
        value['adapter'] = json.loads(json.dumps(value['adapter']).replace(f'{BIN.resolve()}/', '{release}/bin/'))
        value['alerts'] = {'command': [sys.executable, '-I', str(script)], 'producer_id': 'test', 'receiving_scope': 'test', 'resource_ref': 'test'}
        entry.write_text(json.dumps(value))
        self.unit.write_text(UNIT.format(found=self.found, python=sys.executable, log=self.at / 'entry.log'))
        self.ctl('daemon-reload')
        self.ctl('start', '--no-block', self.unit.name)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.ctl('kill', '--kill-whom=all', '--signal=KILL', self.unit.name)
        self.ctl('stop', self.unit.name)
        self.unit.unlink()
        self.state.unlink()

    @staticmethod
    def ctl(*args):
        assert 'OWN_MANAGER' in os.environ, 'not on the manager of the host'
        return own_manager.ctl(*args).stdout.strip()

    def kill(self):
        """SIGKILL to the entry that runs. Between two starts the unit has no process and says 0, which `kill` takes for the group of this test."""
        pid = wait('its process', lambda: int(self.ctl('show', '-p', 'MainPID', '--value', self.unit.name) or 0), 60)
        assert pid > 1, pid
        os.kill(pid, signal.SIGKILL)

    def alerted(self):
        """The alert that it does not open, for its project, is open: one episode, told once however many starts it has."""
        told = [json.loads(line) for line in self.alerts.read_text().splitlines()] if self.alerts.exists() else []
        told = [p for p in told if p['phase'] == 'opening_refused']
        return told and told[-1]['processing_state'] == 'open' and 'project' in told[-1]['summary']

    def record(self):
        return json.loads((self.at / 'release.json').read_text())

    def files(self):
        return [p.read_bytes() for p in (self.at / 'entry.json', self.at / 'projects.json', self.unit)]

    def use(self, release, by):
        env = {**os.environ, 'DAIMON_CORE_RELEASES': str(self.found)}
        time.sleep(1.1)  # `current` is set at another moment, in seconds
        return subprocess.run([sys.executable, '-B', str(self.found / by / 'scripts/topic/daimon-release'), 'use', release],
                              capture_output=True, text=True, env=env, timeout=600)

    def serves(self, release):
        """This release serves, and has opened."""
        def there():
            try:
                self.node.status = 'http://' + json.loads((self.at / 'ready.json').read_text())['status']
                with urllib.request.urlopen(self.node.status + '/v1/health', timeout=10) as answer:
                    running = json.load(answer)['release']['running']
                return running == release and self.record().get('opened') == release
            except (OSError, ValueError, KeyError):
                return False
        wait(f'{release} serves', there, 120)

    def project(self):
        """The project that the store has, whatever serves."""
        with sqlite3.connect(f'file:{self.at}/entry/core.sqlite?mode=ro', uri=True) as db:
            found = [json.loads(b) for (b,) in db.execute("SELECT body FROM docs WHERE kind = 'conversation_project'")]
        return [p['project'] for p in found if p['conversation'] == self.node.key]


def there_and_back(route, killed):
    with kept.entries(('Judge*', route), ('Alpha', 'codex'), **SETTINGS) as (_, judge, alpha), tempfile.TemporaryDirectory() as root, \
            Topic(judge, pathlib.Path(root)) as topic:
        topic.serves('later')
        whole = topic.files()
        kept.ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=First')
        kept.back(alpha, 'First')
        session = kept.of(judge, 'alpha-net')['id']
        # One turn holds the crossing, so that what comes between is seen.
        judge.say('Long [fixture:slow=9000,reply=long]')
        wait('the long turn', lambda: judge.key in kept.live(judge), 30)
        kept.ask(alpha, 'Judge', 'alpha-net', 'slow=5000+report=done:closed+reply=One')
        wait('the ruling', lambda: f'{judge.key}#alpha-net' in kept.live(judge), 40)
        done = topic.use('earlier', by='later')
        assert done.returncode == 0 and 'not ready' not in done.stdout, done
        if killed:
            topic.kill()
        topic.serves('earlier')
        assert topic.files() == whole
        if not killed:  # its word is given by the entry that was killed, when it is back
            wait('who asked is told', lambda: [o for o in alpha.observe()['originals'] if 'Stopped for now' in o['text']], 40)
        judge.say('Third [fixture:reply=three]')
        wait('its own answer', lambda: 'three' in given(judge), 60)
        assert not kept.returns(alpha, 'One')
        # The act of the way here is of the launcher that knows nothing.
        done = topic.use('later', by='earlier')
        assert done.returncode == 0, done
        topic.serves('later')
        kept.back(alpha, 'One')
        kept.rest(judge)
        time.sleep(3)
        assert topic.files() == whole
        assert len(kept.returns(alpha, 'One')) == 1 and given(judge).count('three') == 1 and (killed or given(judge).count('long') == 1), given(judge)
        assert kept.health(judge)['conversation']['project'] == 'beta-net' == topic.project()[0], kept.health(judge)
        assert kept.of(judge, 'alpha-net')['id'] == session
        # Work that is opened after the switch: the earlier one does not take the Topic, and this one goes on with all of it.
        judge.say('Longer [fixture:slow=9000,reply=longer]')
        wait('the longer turn', lambda: kept.live(judge), 30)
        done = topic.use('earlier', by='later')
        assert done.returncode == 0, done
        kept.ask(alpha, 'Judge', 'alpha-net', 'reply=Two')
        wait('the refusal', lambda: topic.record().get('refused'), 120)
        topic.serves('later')
        refused = topic.record()['refused']
        assert refused['release'] == 'earlier' and not refused['stopped'] and 'open work' in refused['why'], refused
        kept.back(alpha, 'Two')
        assert topic.files() == whole and kept.health(judge)['conversation']['project'] == 'beta-net'


def lost(route):
    with kept.entries(('Judge*', route), ('Alpha', 'codex'), **SETTINGS) as (_, judge, _alpha), tempfile.TemporaryDirectory() as root, \
            Topic(judge, pathlib.Path(root)) as topic:
        topic.serves('later')
        path = topic.at / 'projects.json'
        kept_file = path.read_bytes()

        def refused(what, release):
            for change in (path.unlink, lambda: path.write_text('{"projects_registry"')):
                topic.serves(release)
                change()
                what()
                path.write_bytes(kept_file)

        def does_not_open():
            log = topic.at / 'entry.log'
            before = len(log.read_text())
            topic.kill()
            wait('it says why', lambda: any(w in log.read_text()[before:] for w in ('is for project beta-net', 'projects.json: ')), 60)
            wait('its alert', topic.alerted, 60)
            assert topic.project() == ['beta-net']
            time.sleep(5)
            assert topic.project() == ['beta-net'] and 'running' not in ran_health(judge), 'it serves with no project'

        refused(does_not_open, 'later')
        topic.serves('later')
        assert kept.health(judge)['conversation'] == {'project': 'beta-net'}
        done = topic.use('earlier', by='later')
        assert done.returncode == 0, done
        topic.serves('earlier')

        def not_used():
            done = topic.use('later', by='earlier')
            assert done.returncode and 'Nothing changed' in done.stderr and 'project' in done.stderr, done
            assert (topic.found / 'current').readlink().name == 'earlier'

        refused(not_used, 'earlier')
        assert topic.use('later', by='earlier').returncode == 0
        topic.serves('later')
        assert kept.health(judge)['conversation'] == {'project': 'beta-net'}


def ran_health(node):
    try:
        with urllib.request.urlopen(node.status + '/v1/health', timeout=5) as answer:
            return json.load(answer).get('release') or {}
    except (OSError, ValueError):
        return {}


if __name__ == '__main__':
    own_manager.own()
    run([('X1 there and back by `use`, each release with its own launcher, claude-agent-sdk', lambda: there_and_back('claude-agent-sdk', False)),
         ('X2 the same, killed before it crosses, codex', lambda: there_and_back('codex', True)),
         ('X3 a project whose file is lost keeps the Topic from opening, and is still there', lambda: lost('codex'))])
