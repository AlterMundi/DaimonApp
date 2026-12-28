#!/usr/bin/env python3
"""A Topic with a project and open work goes to the earlier release and comes
back, by `daimon-release use`, as units of a systemd manager of this test alone
(tests/own_manager.py). Each release runs its own launcher: the earlier one's
start-topic, releases.py and daimon-release are those of its commit
(EARLIER_RELEASE, or the one its programs say) or, where OLD_BIN is of a whole
release, that release's.

A case with (*) needs an earlier release that knows nothing of projects. With a
later one it is not run: that is printed, and it does not count as passed.

X1. `use` of the earlier one while a project's commission runs. The Topic stays
    here, and says why and since when; another request that comes for the
    project is not begun, and a message is answered. When the commission ends
    it crosses by itself, and the earlier one answers that request. No file of
    the Topic changes. `use` of this one again, with the earlier one's launcher:
    the same project, the same native session, all of it answered once.
X2. (*) the same on the other harness, with the entry killed while it waits: the
    earlier launcher is told that work is open, this one goes on with it, and
    crosses by itself when it ends.
X3. `projects.json` is lost while the store has a project: the entry does not
    open, says why, and is alerted; `use` from the earlier one is refused with
    the same reason and changes nothing. With the file there again it opens by
    itself, and the project is there.
X4. (*) this release does not start any more, with a commission open: a person
    closes it (`daimon-release close-projects`), whoever asked reads why, and
    the Topic opens on the earlier one. Its request after that is answered.
X5. this release is tried, does not start, and gives no answer about the way
    back either. The Topic is not left stopped: it is asked again, with one
    alert and one message in the Topic, whose answer is lost, and opens on the
    earlier one once there is an answer. Only with an earlier launcher that
    knows of it (`Silent` in its releases.py).
X6. (*) as X4, and the ledger takes nothing when a person closes: the Topic is left
    stopped, that is said, and nobody is told anything. Run again once it does,
    whoever asked is told once, and the earlier one serves.
X7. (*) a project's commission ends and the entry is killed before its answer is in
    the ledger. The earlier one does not serve until it is; the answer comes
    once, and nothing is done again.
X8. (*) a person's message is passed on to a project while this release is tried,
    which then does not open. What was begun is not left behind in silence: the
    Topic does not attend, with its alert, a person closes the work, and the earlier
    one serves. The message is not done again, and what became of it is told.
X9. (*) what the earlier release needs cannot be written when it is to open: it is
    not opened, this one goes on and says so, and a request of a project is its
    own. Once it can, `use` again crosses.
X10. with the entry down and requests of a project that the earlier release needs,
    `use` and `status` only tell: they write nothing in the store. What it needs is
    left when its launcher opens it, and not before.

X11. a command of the Topic goes on in its own group with no worker to answer for it. Neither this release, nor the start of the entry that was killed, leaves
    for the earlier one meanwhile: it says which it is and how it is ended, in `status` and by the alert of a day, and a message is answered. Once a
    person ended it, by that line, the Topic crosses by itself.

usage: project_crossing.py <daimon-test-entry> <daimon-reference-adapter> OLD_BIN
"""
import contextlib
import json
import os
import pathlib
import shutil
import signal
import socket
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
from project_checks import given, records  # noqa: E402

OLD = pathlib.Path(sys.argv[3]).resolve()
KNOWS = kept.knows_projects(OLD)
REPO = pathlib.Path(__file__).resolve().parents[2]
LAUNCHER = ('releases.py', 'start-topic', 'daimon-release')
BESIDE = ('deploy-topic.sh', 'topic-switch.sh', 'owed.py', 'topic-unfinished.py')  # what `close-projects` starts it again with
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
[Install]
WantedBy=default.target
'''
RELAY = '''[Service]
Environment=DAIMON_CORE_RELEASES={found}
ExecStart={python} -I {found}/current/scripts/topic/start-topic judge relay --listen 127.0.0.1:{port}
[Install]
WantedBy=default.target
'''
# The entry here speaks with the test's Bot API: of a relay only that it runs and listens is looked at.
STANDS = '''import socket, sys, time
s = socket.create_server(("127.0.0.1", int(sys.argv[2].split(":")[1])))
time.sleep(86400)
'''
# A release that breaks: where there is a file `broken`, it does not serve; `silent`, it says nothing of the way back.
BREAKS = '''#!/bin/sh
at=$(dirname "$(readlink -f "$0")")
case "$1" in
  rollback-check) [ ! -e "$at/silent" ] || exit 1;;
  /*) [ ! -e "$at/broken" ] || exit 1;;
esac
exec "$at/daimon-entry.real" "$@"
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
    for name in (*LAUNCHER, *BESIDE):
        (at / 'scripts/topic' / name).write_text(scripts(f'scripts/topic/{name}'))
    (at / 'scripts/telegram_relay.py').write_text(STANDS)
    (at / 'v1-acceptance-record.json').write_text(json.dumps({'complete': True, 'commit': commit_of(bins)}))
    summed(at)


def summed(at):
    sums = subprocess.run(['sha256sum', 'bin/daimon-entry', *(f'scripts/topic/{n}' for n in LAUNCHER)], cwd=at, capture_output=True, text=True, check=True)
    (at / 'release.sha256').write_text(sums.stdout)


def of_earlier(path):
    """A file of the earlier release: of that release where it is whole, or of its commit."""
    if (OLD.parent / 'release.sha256').exists():
        return (OLD.parent / path).read_text()
    commit = os.environ.get('EARLIER_RELEASE') or commit_of(OLD)
    return subprocess.run(['git', 'show', f'{commit}:{path}'], cwd=REPO, capture_output=True, text=True, check=True).stdout


def earlier(at):
    if (OLD.parent / 'release.sha256').exists():
        shutil.copytree(OLD.parent, at, symlinks=True)
        (at / 'scripts/telegram_relay.py').write_text(STANDS)
        summed(at)
    else:
        package(at, OLD, of_earlier)
    assert 'projects.json' not in ''.join((at / 'scripts/topic' / n).read_text() for n in LAUNCHER), 'it knows them: this shows nothing'


class Topic:
    """The conversation of a node, taken from the test that made it, as a Topic of this home: its files, its unit and its two releases."""

    def __init__(self, node, root, first='later'):
        self.node, self.at, self.found = node, node.root, root / 'releases'
        kept.stop(node)
        package(self.found / 'later', BIN.resolve(), lambda p: (REPO / p).read_text())
        earlier(self.found / 'earlier')
        (self.found / 'current').symlink_to(first)
        home = pathlib.Path.home()
        self.unit = home / '.config/systemd/user/daimon-judge.service'
        self.unit.parent.mkdir(parents=True, exist_ok=True)
        (home / '.local/state').mkdir(parents=True, exist_ok=True)
        self.state = home / '.local/state/daimon-judge'
        self.state.symlink_to(self.at)
        (self.at / 'core').symlink_to('entry')
        self.alerts = root / 'alerts'
        script = root / 'alert.py'
        script.write_text('import json, os, sys, time\np = json.load(sys.stdin)\n'
                          f'open({str(self.alerts)!r}, "a").write(json.dumps(p) + "\\n")\n'
                          f'os.path.exists({str(self.alerts) + ".slow"!r}) and time.sleep(4)\n'
                          'print(json.dumps({**{k: p[k] for k in ("schema", "producer_id", "incident_id", "revision")}, "accepted_at": p["updated_at"], "idempotent": False}))\n')
        entry = self.at / 'entry.json'
        value = json.loads(entry.read_text())
        value['adapter'] = json.loads(json.dumps(value['adapter']).replace(f'{BIN.resolve()}/', '{release}/bin/'))
        value['alerts'] = {'command': [sys.executable, '-I', str(script)], 'producer_id': 'test', 'receiving_scope': 'test', 'resource_ref': 'test'}
        entry.write_text(json.dumps(value))
        self.unit.write_text(UNIT.format(found=self.found, python=sys.executable, log=self.at / 'entry.log'))
        self.relay = self.unit.with_name('daimon-judge-relay.service')
        with socket.socket() as free:
            free.bind(('127.0.0.1', 0))
            self.relay.write_text(RELAY.format(found=self.found, python=sys.executable, port=free.getsockname()[1]))
        self.ctl('daemon-reload')
        self.ctl('enable', self.unit.name, self.relay.name)
        self.ctl('start', '--no-block', self.unit.name)

    def __enter__(self):
        return self

    def __exit__(self, kind, *_):
        if kind:
            print((self.at / 'entry.log').read_text()[-4000:], flush=True)
        self.ctl('kill', '--kill-whom=all', '--signal=KILL', self.unit.name)
        self.ctl('stop', self.unit.name, self.relay.name)
        self.ctl('disable', self.unit.name, self.relay.name)
        self.unit.unlink()
        self.relay.unlink()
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
        time.sleep(1.1)  # `current` is set at another moment, in seconds
        return self.act(by, 'use', release)

    def act(self, by, *args):
        return subprocess.run([sys.executable, '-B', str(self.found / by / 'scripts/topic/daimon-release'), *args],
                              capture_output=True, text=True, env={**os.environ, 'DAIMON_CORE_RELEASES': str(self.found)}, timeout=600)

    def breaks_now(self, silent=False):
        """The later release does not start any more, and says nothing of the way back where it is `silent`."""
        at = self.found / 'later/bin'
        (at / 'daimon-entry').rename(at / 'daimon-entry.real')
        (at / 'daimon-entry').write_text(BREAKS)
        (at / 'daimon-entry').chmod(0o755)
        for what in ('broken', *(['silent'] if silent else [])):
            (at / what).write_text('')
        summed(at.parent)
        return at

    def serves(self, release, seconds=120):
        """This release serves, and has opened. One that start-topic refuses for its relay again and again will not."""
        refused = f'start-topic: the relay of {release} does not listen'
        log = self.at / 'entry.log'
        before = log.read_text().count(refused) if log.exists() else 0

        def there():
            assert not log.exists() or log.read_text().count(refused) < before + 3, f'{release} does not serve: its relay did not listen in 3 starts'
            with contextlib.suppress(OSError, ValueError):
                return self.health().get('running') == release and self.record().get('opened') == release
        wait(f'{release} serves', there, seconds)

    def health(self):
        """What the entry that runs now says of its release; each start has its own address."""
        try:
            self.node.status = 'http://' + json.loads((self.at / 'ready.json').read_text())['status']
            with urllib.request.urlopen(self.node.status + '/v1/health', timeout=5) as answer:
                return json.load(answer).get('release') or {}
        except (OSError, ValueError, KeyError):
            return {}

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
        kept.ask(alpha, 'Judge', 'alpha-net', f'slow={40000 if killed else 20000}+report=done:closed+reply=One')
        wait('the ruling', lambda: f'{judge.key}#alpha-net' in kept.live(judge), 40)
        done = topic.use('earlier', by='later')
        assert done.returncode == 0, done
        if killed:
            topic.kill()
            wait('it goes on here', lambda: topic.health().get('running') == 'later' and topic.health().get('waits'), 120)
            assert 'refused' not in topic.record(), topic.record()
        said = wait('it says why', lambda: (h := topic.health()) and 'alpha-net' in (h.get('waits') or '') and h, 60)
        assert said['running'] == 'later' and said['current'] == 'earlier' and said['since'] > 0 and ('before projects' in said['waits']) != KNOWS, said
        # One that comes now is not begun, and a message is answered.
        kept.ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=Next')
        wait('the next one waits', lambda: kept.views(judge)['alpha-net']['queued'] == 1, 40)
        if not killed:
            judge.say('Meanwhile [fixture:reply=here]')
            wait('its answer', lambda: 'here' in given(judge), 40)
            assert topic.health()['running'] == 'later'
        topic.serves('earlier')
        assert topic.files() == whole
        kept.back(alpha, 'One')
        kept.back(alpha, 'Next')
        judge.say('Third [fixture:reply=three]')
        wait('its own answer', lambda: 'three' in given(judge), 60)
        # The act of the way here is of the launcher that knows nothing.
        done = topic.use('later', by='earlier')
        assert done.returncode == 0, done
        topic.serves('later')
        kept.ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=Last')
        kept.back(alpha, 'Last')
        kept.rest(judge)
        time.sleep(3)
        assert topic.files() == whole
        assert [len(kept.returns(alpha, n)) for n in ('First', 'One', 'Next', 'Last')] == [1] * 4 and given(judge).count('three') == 1, given(judge)
        assert kept.health(judge)['conversation']['project'] == 'beta-net' == topic.project()[0], kept.health(judge)
        r = kept.of(judge, 'alpha-net')
        texts = '\n'.join(kept.texts(r))
        assert r['id'] == session and texts.count('reply=One') == 1 and ('reply=Next' in texts) == KNOWS, r


def closed_by_a_person(route):
    with kept.entries(('Judge*', route), ('Alpha', 'codex'), **SETTINGS) as (_, judge, alpha), tempfile.TemporaryDirectory() as root, \
            Topic(judge, pathlib.Path(root)) as topic:
        topic.serves('later')
        whole = topic.files()
        kept.ask(alpha, 'Judge', 'alpha-net', 'slow=600000+reply=One')
        wait('the ruling', lambda: f'{judge.key}#alpha-net' in kept.live(judge), 40)
        kept.ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=Next')
        wait('the next one waits', lambda: kept.views(judge)['alpha-net']['queued'] == 1, 40)
        topic.breaks_now()
        done = topic.use('earlier', by='later')
        assert done.returncode == 0, done
        topic.kill()
        wait('the refusal', lambda: topic.record().get('refused'), 120)
        refused = topic.record()['refused']
        assert refused['release'] == 'earlier' and 'open work' in refused['why'], refused
        done = topic.act('later', 'close-projects', 'judge', 'it does not start')
        assert done.returncode == 0, done
        topic.serves('earlier')
        assert topic.files() == whole
        [told] = wait('who asked is told', lambda: [o['text'] for o in alpha.observe()['originals'] if 'Closed before its end' in o['text']], 60)
        assert 'it does not start' in told, told
        kept.back(alpha, 'Next')
        time.sleep(5)
        assert len(kept.returns(alpha, 'Next')) == 1 and not kept.returns(alpha, 'One')
        assert len([o for o in alpha.observe()['originals'] if 'it does not start' in o['text']]) == 1


@contextlib.contextmanager
def ledger_full(topic):
    """The ledger takes no answer meanwhile, for a write that fails and not for one that waits."""
    path = json.loads((topic.at / 'entry.json').read_text())['flag_store']

    def does(sql):
        with contextlib.closing(sqlite3.connect(path, timeout=30)) as db, db:
            db.execute(sql)
    does("CREATE TRIGGER of_this_test BEFORE INSERT ON obligation_events BEGIN SELECT RAISE(ABORT, 'full'); END")
    try:
        yield
    finally:
        does('DROP TRIGGER of_this_test')


def not_told_yet(route):
    with kept.entries(('Judge*', route), ('Alpha', 'codex'), **SETTINGS) as (_, judge, alpha), tempfile.TemporaryDirectory() as root, \
            Topic(judge, pathlib.Path(root)) as topic:
        topic.serves('later')
        kept.ask(alpha, 'Judge', 'alpha-net', 'slow=600000+reply=One')
        wait('the ruling', lambda: f'{judge.key}#alpha-net' in kept.live(judge), 40)
        topic.breaks_now()
        assert topic.use('earlier', by='later').returncode == 0
        topic.kill()
        wait('the refusal', lambda: topic.record().get('refused'), 120)
        told = lambda: [o for o in alpha.observe()['originals'] if 'it does not start' in o['text']]  # noqa: E731
        with ledger_full(topic):
            for _ in range(2):
                done = topic.act('later', 'close-projects', 'judge', 'it does not start')
                assert done.returncode and 'run this again' in done.stdout + done.stderr, done
                assert topic.ctl('show', '-p', 'ActiveState', '--value', topic.unit.name) in ('inactive', 'failed') and not told()
        done = topic.act('later', 'close-projects', 'judge', 'it does not start')
        assert done.returncode == 0, done
        topic.serves('earlier')
        wait('who asked is told', told, 60)
        kept.ask(alpha, 'Judge', None, 'report=done:closed+reply=After')
        kept.back(alpha, 'After')
        assert len(told()) == 1 and not kept.returns(alpha, 'One'), told()


def killed_before_it_is_written(route):
    with kept.entries(('Judge*', route), ('Alpha', 'codex'), **SETTINGS) as (_, judge, alpha), tempfile.TemporaryDirectory() as root, \
            Topic(judge, pathlib.Path(root)) as topic:
        topic.serves('later')
        kept.ask(alpha, 'Judge', 'alpha-net', 'slow=8000+report=done:closed+reply=One')
        wait('the ruling', lambda: f'{judge.key}#alpha-net' in kept.live(judge), 40)
        with ledger_full(topic):
            wait('its turn ends', lambda: not kept.live(judge), 40)
            assert topic.use('earlier', by='later').returncode == 0
            topic.kill()
            until = time.monotonic() + 30
            while time.monotonic() < until:
                assert topic.record().get('ran') != 'earlier' and not kept.returns(alpha, 'One'), topic.record()
                time.sleep(0.5)
        kept.back(alpha, 'One')
        topic.serves('earlier')
        kept.ask(alpha, 'Judge', None, 'report=done:closed+reply=After')
        kept.back(alpha, 'After')
        given_ = [p for p in project_prompts(judge) if 'reply=One' in p]
        assert len(kept.returns(alpha, 'One')) == 1 and len(given_) == 1, given_


def only_told(route):
    with kept.entries(('Judge*', route), ('Alpha', 'codex'), **SETTINGS) as (_, judge, alpha), tempfile.TemporaryDirectory() as root, \
            Topic(judge, pathlib.Path(root)) as topic:
        topic.serves('later')
        kept.ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=One')
        kept.back(alpha, 'One')
        kept.rest(judge)
        topic.ctl('stop', topic.unit.name)

        def store():
            return [p.read_bytes() for p in (topic.at / 'entry/core.sqlite', topic.at / 'entry/core.sqlite-wal') if p.exists()]
        before = store()
        for args in (('use', 'earlier'), ('status',), ('status', '--json')):
            done = topic.act('later', *args)
            assert 'judge' in done.stdout or args[0] == 'use' and done.returncode == 0, done
            assert store() == before and not kept.left(judge), f'{args} wrote in the store'
        topic.ctl('start', '--no-block', topic.unit.name)
        topic.serves('earlier')
        assert bool(kept.left(judge)) != KNOWS, 'what an earlier release needs is left for one from before the projects, and for no other'
        kept.ask(alpha, 'Judge', None, 'report=done:closed+reply=After')
        kept.back(alpha, 'After')
        assert [len(kept.returns(alpha, n)) for n in ('One', 'After')] == [1] * 2


def unattended(route):
    with kept.entries(('Judge*', route), ('Alpha', 'codex'), **SETTINGS) as (_, judge, _alpha), tempfile.TemporaryDirectory() as root, \
            Topic(judge, pathlib.Path(root)) as topic:
        topic.serves('later')
        judge.say('First [fixture:reply=one]')
        wait('its answer', lambda: 'one' in given(judge), 60)
        config = json.loads((topic.at / 'entry.json').read_text())  # `status` asks where this says
        (topic.at / 'entry.json').write_text(json.dumps({**config, 'status': judge.status.removeprefix('http://')}))
        scope, at = 'run-daimon-judge.of-this-test.scope', pathlib.Path(root) / 'command'
        code = f'import os, time\nif os.fork(): os._exit(0)\nopen({str(at)!r}, "w").write(str(os.getpid()))\ntime.sleep(1000)\n'
        subprocess.run(['/usr/bin/systemd-run', '--user', '--scope', '--quiet', '--collect', '--slice=work.slice', f'--unit={scope}', sys.executable, '-c', code], check=True, timeout=30)
        pid = wait('the command', lambda: at.exists() and at.read_text(), 20)
        line = f'PID {pid} goes on unattended until it ends, or: systemctl --user stop {scope}'
        try:
            assert topic.use('earlier', by='later').returncode == 0
            wait('it says what it waits for', lambda: line in (topic.health().get('waits') or ''), 60)
            topic.kill()
            wait('it is not left at its start either', lambda: 'did not open' in (topic.at / 'entry.log').read_text() and line in (topic.at / 'entry.log').read_text(), 60)
            wait('it goes on here', lambda: line in (topic.health().get('waits') or ''), 120)
            assert topic.record()['ran'] == 'later' and 'refused' not in topic.record(), topic.record()
            [of] = [t for t in json.loads(topic.act('later', 'status', '--json').stdout)['topics'] if t['topic'] == 'judge']
            assert of['state'] == 'has not crossed' and line in of['why'], of
            judge.say('Second [fixture:reply=two]')
            wait('its answer', lambda: 'two' in given(judge), 60)
            link, day = topic.found / 'current', time.time() - 25 * 3600
            os.utime(link, (day, day), follow_symlinks=False)
            wait('it is alerted after a day', lambda: topic.alerts.exists() and any(
                p['phase'] == 'release_behind' and line in p['summary'] for p in map(json.loads, topic.alerts.read_text().splitlines())), 60)
            assert pathlib.Path(f'/proc/{pid}').exists() and topic.health()['running'] == 'later'
        finally:
            topic.ctl('stop', scope)
        topic.serves('earlier')
        judge.say('Third [fixture:reply=three]')
        wait('its answer', lambda: 'three' in given(judge), 60)
        assert [given(judge).count(w) for w in ('one', 'two', 'three')] == [1] * 3, given(judge)


def not_left(route):
    with kept.entries(('Judge*', route), ('Alpha', 'codex'), **SETTINGS) as (_, judge, alpha), tempfile.TemporaryDirectory() as root, \
            Topic(judge, pathlib.Path(root)) as topic:
        topic.serves('later')
        kept.ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=One')
        kept.back(alpha, 'One')
        session = kept.of(judge, 'alpha-net')['id']
        with kept.takes_nothing_for_an_earlier_one(topic.at / 'entry'):
            assert topic.use('earlier', by='later').returncode == 0
            wait('it is refused', lambda: topic.record().get('refused'), 180)
            topic.serves('later')
            kept.ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=Two')
            kept.back(alpha, 'Two')
        refused = topic.record()
        assert refused['refused']['release'] == 'earlier' and refused['ran'] == 'later' and not kept.left(judge), refused
        assert kept.of(judge, 'alpha-net')['id'] == session and topic.health()['current'] == 'earlier', topic.health()
        assert topic.use('earlier', by='later').returncode == 0
        topic.serves('earlier')
        kept.ask(alpha, 'Judge', None, 'report=done:closed+reply=After')
        kept.back(alpha, 'After')
        assert [len(kept.returns(alpha, n)) for n in ('One', 'Two', 'After')] == [1] * 3


def project_prompts(node):
    return [t for r in records(node) for t in kept.texts(r)]


def tried_with_a_project(route):
    with kept.entries(('Judge*', route), ('Alpha', 'codex'), **SETTINGS) as (_, judge, _alpha), tempfile.TemporaryDirectory() as root, \
            Topic(judge, pathlib.Path(root), first='earlier') as topic:
        topic.serves('earlier')
        assert topic.use('later', by='earlier').returncode == 0
        wait('it is tried', lambda: topic.health().get('running') == 'later' and topic.record().get('trying'), 60)
        judge.say('Hold the second door [fixture:consult=own,about=alpha-net,consulted_do=slow=600000,reply=Passed on]')
        wait('the project works', lambda: f'{judge.key}#alpha-net' in kept.live(judge), 40)
        pathlib.Path(f'{topic.alerts}.slow').touch()  # whoever alerts has the place of the entry until it is answered, and outlives a stop of the unit
        topic.breaks_now()
        assert topic.record().get('opened') == 'earlier', 'it opened before this could look'
        topic.kill()
        wait('no release can take it', lambda: (topic.record().get('silent') or {}).get('no'), 120)
        assert 'open work' in topic.record()['silent']['why'], topic.record()
        told = lambda: [p for p in map(json.loads, topic.alerts.read_text().splitlines()) if 'cannot take' in p['summary']]  # noqa: E731
        wait('it is alerted', lambda: topic.alerts.exists() and told(), 30)  # after its record
        assert len({p['incident_id'] for p in told()}) == 1, told()
        done = topic.act('later', 'close-projects', 'judge', 'the new one does not open')
        # `later` is tried again first, which may outlast what waits for it to run.
        assert done.returncode == 0 or 'its projects were closed' in done.stderr, done
        topic.serves('earlier')
        # In a turn of its own: the next words would have one answer with it.
        wait('it is told', lambda: any('the new one does not open' in t for t in given(judge)), 60)
        judge.say('And now [fixture:reply=after it]')
        wait('its answer', lambda: 'after it' in given(judge), 60)
        said = [o['text'] for o in judge.observe()['originals'] if 'the new one does not open' in o['text']]
        times = [sum('Hold the second door' in t for t in kept.texts(r)) for r in records(judge)]
        told = [t for t in given(judge) if 'the new one does not open' in t]
        assert (len(said), len(told), given(judge, 'progress').count('Passed on'), max(times)) == (1, 1, 1, 1), (said, told, times)


def silent(route):
    with kept.entries(('Judge*', route), ('Alpha', 'codex'), **SETTINGS) as (_, judge, _alpha), tempfile.TemporaryDirectory() as root, \
            Topic(judge, pathlib.Path(root), first='earlier') as topic:
        topic.serves('earlier')
        judge.say('First [fixture:reply=one]')
        wait('its answer', lambda: 'one' in given(judge), 60)
        at = topic.breaks_now(silent=True)
        assert topic.use('later', by='earlier').returncode == 0
        judge.bot.drop_when = lambda body: 'cannot start' in (body.get('text') or '')
        wait('it was asked in vain more than five times', lambda: (topic.record().get('silent') or {}).get('times', 0) >= 7, 600)
        told = [m for m in judge.bot.sent if 'cannot start' in m['text']]
        assert 'refused' not in topic.record() and len(told) == 1, (topic.record(), told)
        alerts = [p for p in map(json.loads, topic.alerts.read_text().splitlines()) if 'times in a row' in p['summary']]
        assert alerts and len({p['incident_id'] for p in alerts}) == 1, alerts
        (at / 'silent').unlink()
        topic.serves('earlier', 700)  # the pause has grown by then
        judge.say('Second [fixture:reply=two]')
        wait('its answer', lambda: 'two' in given(judge), 60)
        assert given(judge).count('one') == 1 and 'silent' not in topic.record(), topic.record()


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
            assert topic.project() == ['beta-net'] and 'running' not in topic.health(), 'it serves with no project'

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


if __name__ == '__main__':
    own_manager.own()
    knows = 'class Silent' in of_earlier('scripts/topic/releases.py')
    if not knows:
        print('X5 is not run: the launcher of the earlier release takes a silence for a refusal', flush=True)
    from_before = [  # (*)
        ('X2 the same, killed before it crosses, codex', lambda: there_and_back('codex', True)),
        ('X4 one that does not start: a person closes its projects, and the earlier one serves', lambda: closed_by_a_person('claude-agent-sdk')),
        ('X6 closed by a person while the ledger takes nothing: it says so, and run again who asked is told once', lambda: not_told_yet('codex')),
        ('X7 killed before the answer of a project is written: it is written once before the earlier one serves', lambda: killed_before_it_is_written('claude-agent-sdk')),
        ('X8 work of a project that a release began while it was tried is not lost in silence, nor done again', lambda: tried_with_a_project('codex')),
        ('X9 what the earlier one needs cannot be written: it is not opened, and this one goes on', lambda: not_left('claude-agent-sdk'))]
    for name, _ in from_before if KNOWS else []:
        print(f'NOT APPLICABLE {name}: the earlier release knows the projects', flush=True)
    run([('X1 there and back by use, each release with its own launcher, claude-agent-sdk', lambda: there_and_back('claude-agent-sdk', False)),
         ('X3 a project whose file is lost keeps the Topic from opening, and is still there', lambda: lost('codex')),
         *([] if KNOWS else from_before),
         ('X10 what is asked only to tell it writes nothing with the entry down', lambda: only_told('codex')),
         ('X11 a command that nobody answers for keeps the Topic here, up or killed, until a person ends it', lambda: unattended('codex')),
         *([('X5 one that does not start and says nothing: the Topic is told once, and is not left stopped', lambda: silent('codex'))] if knows else [])])
