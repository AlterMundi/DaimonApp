#!/usr/bin/env python3
"""An earlier release takes over a conversation that works for a project
(#1914), and this one takes it back. The state is made here, from nothing.

usage: project_rollback.py <daimon-test-entry> <daimon-reference-adapter> OLD_BIN...

Each OLD_BIN holds an earlier release's daimon-entry, daimon-engine-flag and
adapters. For each one, with Claude and with Codex over their fixtures: work
is done for a project, its guide changes under a turn, and the entry is killed
in the middle of another. `rollback-check` names the setting to remove; the
earlier entry then opens the same store, finishes what was cut, works on what
is new, and repeats nothing that was done. This release takes it back and
works for the project again once it is set.

And the conversations kept for projects (#1784): what `rollback-check` says sets
one aside in the middle of a commission; the earlier entry then answers alone,
and this release finds the project's history as it was and finishes what was
open, once. A Stop is one for all, whichever release it is made or lifted in.
Where this release does not open, scripts/topic/start-topic gives the topic
back with nothing of this kept from it.

And the way back that is asked for, `daimon-release use`, with the earlier
release's own scripts as they are in its commit (EARLIER_RELEASE, or the one its
programs say).
"""
import importlib.machinery
import importlib.util
import json
import os
import pathlib
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import routes  # noqa: E402
from harness import run  # noqa: E402
from j_direct import child  # noqa: E402
from j_files import BIN, wait  # noqa: E402
import project_conversations as kept  # noqa: E402
from project_checks import CRITERION, entries, given, prompts, running  # noqa: E402

OLD = [pathlib.Path(p).resolve() for p in sys.argv[3:]]


def configure(node, program_dir, route, **settings):
    """The entry's configuration for the binaries that start next."""
    path = node.root / 'entry.json'
    config = json.loads(path.read_text())
    config['adapter'] = routes.entry_adapter(program_dir, route)
    config.update(settings)
    path.write_text(json.dumps({k: v for k, v in config.items() if v is not None}))


def start(node, program_dir):
    ready = node.root / 'ready.json'
    ready.unlink(missing_ok=True)
    with open(node.root / 'entry.log', 'ab') as log:
        node.entry = child([str(program_dir / 'daimon-entry'), str(node.root / 'entry.json')], stdout=log, stderr=log)
    node.procs.append(node.entry)
    wait('the entry', lambda: ready.exists() and ready.read_text().strip(), 60)
    node.status = 'http://' + json.loads(ready.read_text())['status']


def stop(node):
    node.entry.kill()
    node.entry.wait(10)


def there_and_back(old, route):
    with entries(('Alpha', route, {'project': 'alpha-net'})) as (project, node):
        node.say('First [fixture:slow=2000,reply=one]')
        wait('the first turn', lambda: running(node) and any('First' in p for p in prompts(node)))
        project.write({'docs/criteria/one.md': 'Judge the second way.\n'})
        wait('the first answer', lambda: 'one' in given(node), 40)
        node.say('Second [fixture:slow=2500,reply=two]')
        wait('the second turn', lambda: running(node) and any('Second' in p for p in prompts(node)))
        time.sleep(0.5)
        stop(node)
        check = subprocess.run([str(BIN / 'daimon-entry'), 'rollback-check', str(node.root / 'entry.json')],
                               capture_output=True, text=True, timeout=60)
        assert check.returncode == 1 and 'projects_registry' in check.stdout, check.stdout + check.stderr
        was = json.loads((node.root / 'entry.json').read_text())
        was = {k: was[k] for k in ('projects_registry', 'project')}
        configure(node, old, route, **dict.fromkeys(was))
        start(node, old)
        wait('the cut answer from the earlier entry', lambda: 'two' in given(node), 60)
        node.say('Third [fixture:reply=three]')
        wait('its own answer', lambda: 'three' in given(node), 60)
        stop(node)
        configure(node, BIN.resolve(), route, **was)
        start(node, BIN.resolve())
        node.say('Fourth [fixture:reply=four]')
        wait('the answer after the way back', lambda: 'four' in given(node), 60)
        seen = prompts(node)
        for name, answer in (('First', 'one'), ('Second', 'two'), ('Third', 'three'), ('Fourth', 'four')):
            assert sum(f'{name} [fixture' in p for p in seen) == 1, (name, seen)
            assert given(node).count(answer) == 1, given(node)
        [third] = [p for p in seen if 'Third [fixture' in p]
        [fourth] = [p for p in seen if 'Fourth [fixture' in p]
        assert 'current context]' not in third and 'current context]' in fourth, (third, fourth)
        assert CRITERION in seen[1] or CRITERION in seen[0], seen


def kept_there_and_back(old, route):
    with kept.entries(('Judge*', route), ('Alpha', 'codex')) as (_, judge, alpha):
        kept.ask(alpha, 'Judge', 'alpha-net', 'reply=One')
        kept.back(alpha, 'One')
        session = kept.of(judge, 'alpha-net')['id']
        kept.ask(alpha, 'Judge', 'alpha-net', 'slow=6000+reply=Two')
        wait('the ruling', lambda: kept.live(judge) == {f'{judge.key}#alpha-net'}, 40)
        kept.set_aside(judge)
        wait('its turn at an end', lambda: not kept.live(judge), 30)
        stop(judge)
        was = json.loads((judge.root / 'entry.json').read_text())['projects_registry']
        configure(judge, old, route, projects_registry=None)
        assert not [b for b in kept.check(judge) if 'project' in b], kept.check(judge)
        start(judge, old)
        judge.say('Third [fixture:reply=three]')
        wait('its own answer', lambda: 'three' in given(judge), 60)
        # The ledger offers it both again: it has them, and works on neither.
        time.sleep(4)
        assert not kept.returns(alpha, 'Two')
        assert not [o for o in judge.observe()['originals']
                    if 'reply=' in o['text'] and 'Third' not in o['text'] and o['attempts']], judge.observe()['originals']
        stop(judge)
        configure(judge, BIN.resolve(), route, projects_registry=was)
        start(judge, BIN.resolve())
        kept.back(alpha, 'Two')
        r = kept.of(judge, 'alpha-net')
        assert r['id'] == session and 'reply=One' in '\n'.join(kept.texts(r)), r
        time.sleep(3)
        assert len(kept.returns(alpha, 'Two')) == 1 and given(judge).count('three') == 1
        assert len(kept.returns(alpha, 'One')) == 1
        assert not [o for o in judge.observe()['originals'] if o['conversation'] == judge.key and 'Judge it' in o['text']]


def stopped_there_and_back(old, route):
    with kept.entries(('Judge*', route), ('Alpha', 'codex')) as (_, judge, alpha):
        now = BIN.resolve()
        registry = json.loads((judge.root / 'entry.json').read_text())['projects_registry']

        def release(program_dir):
            stop(judge)
            configure(judge, program_dir, route, projects_registry=registry if program_dir == now else None)
            start(judge, program_dir)

        def says(command, stopped):
            judge.say(command, control={'command': command, 'args': ''})
            wait(command, lambda: kept.main(judge)['stopped'] == stopped and not kept.live(judge), 40)

        kept.ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=One')
        kept.back(alpha, 'One')
        session = kept.of(judge, 'alpha-net')['id']
        # Stopped here and resumed there: the project serves.
        says('/stop', True)
        assert not [b for b in kept.check(judge) if 'kept for one project' in b], kept.check(judge)
        release(old)
        says('/resume', False)
        release(now)
        assert not kept.views(judge)['alpha-net']['stopped']
        kept.ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=Two')
        kept.back(alpha, 'Two')
        # Stopped there: it does not, until it is resumed.
        release(old)
        says('/stop', True)
        release(now)
        kept.ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=Three')
        wait('the request there', lambda: kept.views(judge)['alpha-net']['queued'] == 1, 40)
        time.sleep(3)
        view = kept.views(judge)['alpha-net']
        assert view['stopped'] and not view['resident'] and not kept.returns(alpha, 'Three'), view
        says('/resume', False)
        kept.back(alpha, 'Three')
        assert kept.of(judge, 'alpha-net')['id'] == session


def not_opened(old, route):
    """This release has the settings of projects and open work of one, and does
    not open. start-topic gives the topic back to the earlier one, which
    refuses those settings; tried again, this one has them and goes on."""
    with kept.entries(('Judge*', route), ('Alpha', 'codex')) as (_, judge, alpha), tempfile.TemporaryDirectory() as root:
        now, root = BIN.resolve(), pathlib.Path(root)
        at, entry = judge.root, judge.root / 'entry.json'
        for name, bins in (('earlier', old), ('later', now)):
            (root / name / 'bin').mkdir(parents=True)
            for program in ('daimon-entry', 'daimon-engine-flag'):
                shutil.copy(bins / program, root / name / 'bin')
        kept.ask(alpha, 'Judge', 'alpha-net', 'slow=6000+reply=One')
        wait('the ruling', lambda: kept.live(judge) == {f'{judge.key}#alpha-net'}, 40)
        stop(judge)
        # Where the topic's own adapters are, the earlier entry reads its own.
        configure(judge, old, route)
        registry = json.loads(entry.read_text())['projects_registry']
        releases, start_topic = topic_scripts()
        releases.RELEASES = root
        (root / 'current').symlink_to('later')
        releases.keep(at, {'opened': 'earlier'})
        chosen = [start_topic.choose(at, releases.current()) for _ in range(5)]
        record = releases.record(at)
        assert chosen == ['later'] * 3 + ['earlier'] * 2 and not record['refused']['stopped'], (chosen, record)
        assert 'projects_registry' not in json.loads(entry.read_text()) and releases.left(at)['projects_registry'] == registry, record
        start(judge, old)
        judge.say('Second [fixture:reply=two]')
        wait('its own answer', lambda: 'two' in given(judge), 60)
        assert not kept.returns(alpha, 'One')
        stop(judge)
        # `use` again.
        (root / 'current').unlink()
        time.sleep(1.1)
        (root / 'current').symlink_to('later')
        assert start_topic.choose(at, releases.current()) == 'later'
        assert json.loads(entry.read_text())['projects_registry'] == registry
        configure(judge, now, route)
        start(judge, now)
        kept.back(alpha, 'One')
        time.sleep(3)
        assert len(kept.returns(alpha, 'One')) == 1 and given(judge).count('two') == 1


REPO = pathlib.Path(__file__).resolve().parents[2]
FOUR = {'project': 'beta-net', 'project_conversations': 2, 'project_rest_ms': 600_000}


def commit_of(bins):
    done = subprocess.run([str(bins / 'daimon-engine-flag'), 'acceptance'], capture_output=True, text=True, timeout=30, check=True)
    return json.loads(done.stdout)['commit']


def package(at, bins, scripts):
    """A release whole enough for `daimon-release use`: its own programs, and its scripts (`scripts`: the words of each, by its path)."""
    (at / 'bin').mkdir(parents=True)
    for program in bins.glob('daimon-*'):
        if program.is_file() and not program.suffix:
            shutil.copy(program, at / 'bin')
    for name in ('releases.py', 'start-topic', 'daimon-release'):
        path = at / 'scripts/topic' / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(scripts(f'scripts/topic/{name}'))
    (at / 'v1-acceptance-record.json').write_text(json.dumps({'complete': True, 'commit': commit_of(bins)}))
    sums = subprocess.run(['sha256sum', 'bin/daimon-entry', *(f'scripts/topic/{p.name}' for p in (at / 'scripts/topic').iterdir())],
                          cwd=at, capture_output=True, text=True, check=True)
    (at / 'release.sha256').write_text(sums.stdout)


class Unit(threading.Thread):
    """What systemd does of the unit of a Topic: its start-topic, by `current`, again whenever it ends but with 0."""

    def __init__(self, node, env):
        super().__init__(daemon=True)
        self.node, self.env, self.over, self.ran = node, env, False, []

    def run(self):
        while not self.over:
            (self.node.root / 'ready.json').unlink(missing_ok=True)
            with open(self.node.root / 'entry.log', 'ab') as log:
                self.node.entry = child([sys.executable, '-I', self.env['DAIMON_CORE_RELEASES'] + '/current/scripts/topic/start-topic', 'judge'],
                                        stdout=log, stderr=log, env=self.env)
            self.node.procs[:] = [self.node.entry]
            if self.node.entry.wait() == 0:
                return
            time.sleep(0.5)

    def serves(self, release):
        """This release serves, and has opened."""
        def there():
            try:
                self.node.status = 'http://' + json.loads((self.node.root / 'ready.json').read_text())['status']
                with urllib.request.urlopen(self.node.status + '/v1/health', timeout=10) as answer:
                    running = json.load(answer)['release']['running']
                return running == release and json.loads((self.node.root / 'release.json').read_text()).get('opened') == release
            except (OSError, ValueError, KeyError):
                return False
        wait(f'{release} serves', there, 120)

    def end(self):
        self.over = True
        self.node.entry.kill()
        self.join(20)


def used_there_and_back(old, route, killed):
    """`use` of the earlier release after this one opened, and of this one again: the earlier has scripts that know nothing of projects, and gets a
    configuration that it reads. `killed`: this one ends by itself in the middle, before it crosses."""
    commit = os.environ.get('EARLIER_RELEASE') or commit_of(old)
    with kept.entries(('Judge*', route), ('Alpha', 'codex'), **FOUR) as (_, judge, alpha), tempfile.TemporaryDirectory() as root:
        root = pathlib.Path(root)
        at, entry, found, units = judge.root, judge.root / 'entry.json', root / 'releases', root / '.config/systemd/user'
        package(found / 'later', BIN.resolve(), lambda p: (REPO / p).read_text())
        package(found / 'earlier', old, lambda p: subprocess.run(['git', 'show', f'{commit}:{p}'], cwd=REPO, capture_output=True, text=True, check=True).stdout)
        assert 'projects_registry' not in (found / 'earlier/scripts/topic/releases.py').read_text(), 'it knows them: this shows nothing'
        units.mkdir(parents=True)
        (units / 'daimon-judge.service').write_text('')
        (root / '.local/state').mkdir(parents=True)
        (root / '.local/state/daimon-judge').symlink_to(at)
        (at / 'core').symlink_to('entry')
        # What new Topics are made from has them too, and is no Topic.
        model = root / '.local/state/daimon-model/entry.json'
        model.parent.mkdir()
        model.write_text(json.dumps(FOUR))
        env = {**os.environ, 'HOME': str(root), 'DAIMON_CORE_RELEASES': str(found)}

        def use(release, by=None):
            return subprocess.run([sys.executable, '-B', str(found / (by or release) / 'scripts/topic/daimon-release'), 'use', release],
                                  capture_output=True, text=True, env=env, timeout=300)

        def settings():
            return {k: v for k, v in json.loads(entry.read_text()).items() if k in (*FOUR, 'projects_registry')}
        stop(judge)
        value = json.loads(entry.read_text())
        value['adapter'] = json.loads(json.dumps(value['adapter']).replace(f'{BIN.resolve()}/', '{release}/bin/'))
        entry.write_text(json.dumps(value))
        four, bytes_before = settings(), entry.read_bytes()
        assert len(four) == 4, four
        (found / 'current').symlink_to('later')
        unit = Unit(judge, env)
        unit.start()
        try:
            unit.serves('later')
            kept.ask(alpha, 'Judge', 'alpha-net', 'slow=5000+report=done:closed+reply=One')
            wait('the ruling', lambda: kept.live(judge) == {f'{judge.key}#alpha-net'}, 40)
            # Work is open: neither script changes anything, and this one's says what to do.
            for by in ('earlier', 'later'):
                done = use('earlier', by)
                assert done.returncode and 'Nothing changed' in done.stderr, done
                assert entry.read_bytes() == bytes_before and not (at / 'left-out.json').exists(), by
                assert (found / 'current').readlink().name == 'later'
                assert by != 'later' or 'set it aside with `daimon-entry set-aside' in done.stderr and 'daimon-judge/entry.json' in done.stderr, done.stderr
            order = shlex.split(done.stderr.split('set it aside with `')[1].split('`')[0])
            assert order[:2] == ['daimon-entry', 'set-aside'], order
            subprocess.run([str(found / 'later/bin' / order[0]), *order[1:]], check=True, capture_output=True, timeout=60)
            wait('its turn at an end', lambda: not kept.live(judge), 30)
            # One turn holds the crossing, so that what comes between is seen.
            judge.say('Long [fixture:slow=6000,reply=long]')
            wait('the long turn', lambda: kept.live(judge), 30)
            done = use('earlier', 'later')
            assert done.returncode == 0, done
            assert not settings() and json.loads((at / 'left-out.json').read_text()) == four and json.loads(model.read_text()) == {}
            if killed:
                judge.entry.kill()
            unit.serves('earlier')
            assert not settings()
            judge.say('Third [fixture:reply=three]')
            wait('its own answer', lambda: 'three' in given(judge), 60)
            assert not kept.returns(alpha, 'One')
            done = use('later')
            assert done.returncode == 0, done
            unit.serves('later')
            assert settings() == four and not (at / 'left-out.json').exists() and json.loads(model.read_text()) == FOUR
            kept.back(alpha, 'One')
            kept.rest(judge)
            time.sleep(3)
            assert len(kept.returns(alpha, 'One')) == 1 and given(judge).count('three') == 1 and given(judge).count('long') == 1, given(judge)
            assert kept.health(judge)['conversation']['project'] == 'beta-net', kept.health(judge)
            # Work that is opened once the settings are out: the earlier one does not take the Topic, and this one goes on with its project.
            judge.say('Longer [fixture:slow=9000,reply=longer]')
            wait('the longer turn', lambda: kept.live(judge), 30)
            done = use('earlier', 'later')
            assert done.returncode == 0 and not settings(), done
            kept.ask(alpha, 'Judge', 'alpha-net', 'reply=Two')
            wait('the refusal', lambda: json.loads((at / 'release.json').read_text()).get('refused'), 120)
            unit.serves('later')
            refused = json.loads((at / 'release.json').read_text())['refused']
            assert refused['release'] == 'earlier' and not refused['stopped'] and 'open work' in refused['why'], refused
            assert settings() == four and kept.health(judge)['conversation']['project'] == 'beta-net'
            kept.back(alpha, 'Two')
        finally:
            unit.end()


def follows_current(old):
    """One from before `current` (docs/core-rewrite-entry.md) is not given back to by start-topic."""
    return 'usage' in subprocess.run([str(old / 'daimon-entry'), 'takes-over'], capture_output=True, text=True, timeout=60).stderr


def topic_scripts():
    """releases.py and start-topic, as they are."""
    at = pathlib.Path(__file__).resolve().parents[2] / 'scripts/topic'
    sys.path.insert(0, str(at))
    import releases
    loader = importlib.machinery.SourceFileLoader('start_topic', str(at / 'start-topic'))
    start_topic = importlib.util.module_from_spec(importlib.util.spec_from_loader('start_topic', loader))
    loader.exec_module(start_topic)
    return releases, start_topic


if __name__ == '__main__':
    run([(f'R{n} {old.parent.name} takes over and gives back, {route}',
          lambda old=old, route=route: there_and_back(old, route))
         for n, (old, route) in enumerate(((o, r) for o in OLD for r in ('claude-agent-sdk', 'codex')), 1)]
        + [(f'K{n} {old.parent.name} takes over while a project is set aside, {route}',
            lambda old=old, route=route: kept_there_and_back(old, route))
           for n, (old, route) in enumerate(((o, r) for o in OLD for r in ('claude-agent-sdk', 'codex')), 1)]
        + [(f'N{n} {old.parent.name} serves where this one does not open, {route}',
            lambda old=old, route=route: not_opened(old, route))
           for n, (old, route) in enumerate(((o, r) for o in OLD if follows_current(o) for r in ('claude-agent-sdk', 'codex')), 1)]
        + [(f'U{n} {old.parent.name} by `use` and back{", killed on the way" if killed else ""}, {route}',
            lambda old=old, route=route, killed=killed: used_there_and_back(old, route, killed))
           for n, (old, route, killed) in enumerate(((o, *r) for o in OLD if follows_current(o)
                                                     for r in (('claude-agent-sdk', False), ('codex', True))), 1)]
        + [(f'S{n} {old.parent.name} and this one share a Stop with the projects, {route}',
            lambda old=old, route=route: stopped_there_and_back(old, route))
           for n, (old, route) in enumerate(((o, r) for o in OLD for r in ('claude-agent-sdk', 'codex')), 1)])
