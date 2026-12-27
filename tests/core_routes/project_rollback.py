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

And a turn that gives again what a pause of everything cut, which this release
marks in the store: the earlier entry reads it, ends that turn, and answers what
was written meanwhile.
"""
import contextlib
import importlib.machinery
import importlib.util
import json
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import routes  # noqa: E402
from harness import run  # noqa: E402
from j_direct import child  # noqa: E402
from j_files import BIN, wait  # noqa: E402
import project_conversations as kept  # noqa: E402
from project_checks import CRITERION, entries, given, prompts, running  # noqa: E402
import topic_rows  # noqa: E402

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
        assert 'projects_registry' not in json.loads(entry.read_text()) and record['left_out']['projects_registry'] == registry, record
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


def cut_there_and_back(old, route):
    with topic_rows.topic(route) as x:
        x.say('Build [fixture:slow=6000,reply=BUILT]')
        wait('the turn at work', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        time.sleep(1)
        now = int(time.time() * 1000)
        with contextlib.closing(sqlite3.connect(x.root / 'flag.sqlite', timeout=10)) as db, db:
            db.execute("INSERT INTO pauses(id, person, at, number, until, since) VALUES('trial', '100', ?, 0, ?, ?)",
                       (now // 1000 * 1000, now + 4000, now))
        wait('it goes on after the end', lambda: topic_rows.given(x, 'paused everything') == 1, 40)
        x.say('Weather [fixture:reply=SUNNY]', date=int(time.time()))
        time.sleep(1)
        with contextlib.closing(sqlite3.connect(x.root / 'entry' / 'core.sqlite', timeout=20)) as db:
            turns = [json.loads(body) for [body] in db.execute("SELECT body FROM docs WHERE body LIKE '%\"closed\":true%'")]
        [turn] = turns
        assert len(turn['originals']) == 1 and topic_rows.given(x, 'Weather') == 0, turn
        stop(x)
        configure(x, old, route)
        x.start(old / 'daimon-entry')
        for word in 'BUILT', 'SUNNY':
            wait(f'{word} from the earlier entry', lambda w=word: topic_rows.words(x, w), 60)
        stop(x)
        configure(x, BIN.resolve(), route)
        x.start()
        x.say('Third [fixture:reply=THREE]', date=int(time.time()))
        wait('the answer after the way back', lambda: topic_rows.words(x, 'THREE'), 60)
        for word in 'BUILT', 'SUNNY', 'THREE':
            assert len(topic_rows.words(x, word)) == 1, word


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
        + [(f'S{n} {old.parent.name} and this one share a Stop with the projects, {route}',
            lambda old=old, route=route: stopped_there_and_back(old, route))
           for n, (old, route) in enumerate(((o, r) for o in OLD for r in ('claude-agent-sdk', 'codex')), 1)]
        + [(f'P{n} {old.parent.name} reads a turn that goes on with what a pause cut, {route}',
            lambda old=old, route=route: cut_there_and_back(old, route))
           for n, (old, route) in enumerate(((o, r) for o in OLD for r in ('claude-agent-sdk', 'codex')), 1)])
