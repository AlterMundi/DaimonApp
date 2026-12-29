#!/usr/bin/env python3
"""An earlier release takes over a conversation that works for a project
(#1914), and this one takes it back. The state is made here, from nothing.

usage: project_rollback.py <daimon-test-entry> <daimon-reference-adapter> OLD_BIN...

Each OLD_BIN holds an earlier release's daimon-entry, daimon-engine-flag and
adapters. For each one, with Claude and with Codex over their fixtures: work
is done for a project, its guide changes under a turn, and the entry is killed
in the middle of another. The earlier entry then opens the same store with the
same `entry.json`, finishes what was cut, works on what is new, and repeats
nothing that was done: one from before the projects never looks at
`projects.json`, a later one works for the project. This release takes it back
and works for the project again.

And the conversations kept for projects (#1784): a commission is open, and
another waits for its turn, when a person closes them for the earlier entry
(`close-projects`): it works neither the one that was served nor the one that
was cut again, answers the one that nobody began, and this release then finds
the project's history as it was. A Stop is one for all, whichever release it is
made or lifted in. The way back that is asked for, `daimon-release use`, with
the launcher of each release, is project_crossing.py.
"""
import json
import pathlib
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import routes  # noqa: E402
from harness import run  # noqa: E402
from j_direct import child  # noqa: E402
from j_files import BIN, wait  # noqa: E402
import project_conversations as kept  # noqa: E402
from project_checks import CRITERION, entries, given, prompts, running  # noqa: E402

OLD = [pathlib.Path(p).resolve() for p in sys.argv[3:]]


def configure(node, program_dir, route):
    """The adapters of the binaries that start next; nothing else is another."""
    path = node.root / 'entry.json'
    path.write_text(json.dumps({**json.loads(path.read_text()), 'adapter': routes.entry_adapter(program_dir, route)}))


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
        assert kept.check(node, 1) == []
        configure(node, old, route)
        start(node, old)
        wait('the cut answer from the earlier entry', lambda: 'two' in given(node), 60)
        node.say('Third [fixture:reply=three]')
        wait('its own answer', lambda: 'three' in given(node), 60)
        stop(node)
        configure(node, BIN.resolve(), route)
        start(node, BIN.resolve())
        node.say('Fourth [fixture:reply=four]')
        wait('the answer after the way back', lambda: 'four' in given(node), 60)
        seen = prompts(node)
        for name, answer in (('First', 'one'), ('Second', 'two'), ('Third', 'three'), ('Fourth', 'four')):
            assert sum(f'{name} [fixture' in p for p in seen) == 1, (name, seen)
            assert given(node).count(answer) == 1, given(node)
        [third] = [p for p in seen if 'Third [fixture' in p]
        [fourth] = [p for p in seen if 'Fourth [fixture' in p]
        assert ('current context]' in third) == kept.knows_projects(old) and 'current context]' in fourth, (third, fourth)
        assert CRITERION in seen[1] or CRITERION in seen[0], seen


def kept_there_and_back(old, route):
    with kept.entries(('Judge*', route), ('Alpha', 'codex')) as (_, judge, alpha):
        kept.ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=One')
        kept.back(alpha, 'One')
        session = kept.of(judge, 'alpha-net')['id']
        kept.ask(alpha, 'Judge', 'alpha-net', 'slow=600000+reply=Two')
        wait('the ruling', lambda: kept.live(judge) == {f'{judge.key}#alpha-net'}, 40)
        kept.ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=Waited')
        wait('the next one', lambda: kept.views(judge)['alpha-net']['queued'] == 1, 40)
        stop(judge)
        kept.holds(judge)
        kept.close(judge, 'for the earlier one')
        configure(judge, old, route)
        assert kept.check(judge, 1) == [] and kept.left(judge)
        start(judge, old)
        judge.say('Third [fixture:reply=three]')
        wait('its own answer', lambda: 'three' in given(judge), 60)
        kept.back(alpha, 'Waited')
        # The ledger offers it all again: it has them, and works on none of them twice. One that knows the projects shows what was done there before.
        time.sleep(4)
        before = int(kept.knows_projects(old))
        for name, times in (('One', before), ('Two', before), ('Waited', 1)):
            seen = [o for o in judge.observe()['originals'] if f'reply={name}' in o['text']]
            assert sum(len(o['attempts']) for o in seen) == times, (name, seen)
        stop(judge)
        configure(judge, BIN.resolve(), route)
        start(judge, BIN.resolve())
        kept.ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=Four')
        kept.back(alpha, 'Four')
        r = kept.of(judge, 'alpha-net')
        assert r['id'] == session and 'reply=One' in '\n'.join(kept.texts(r)) and ('reply=Waited' in '\n'.join(kept.texts(r))) == kept.knows_projects(old), r
        time.sleep(3)
        assert given(judge).count('three') == 1 and not kept.returns(alpha, 'Two')
        assert [len(kept.returns(alpha, n)) for n in ('One', 'Waited', 'Four')] == [1, 1, 1]
        told = [o['text'] for o in alpha.observe()['originals'] if 'for the earlier one' in o['text']]
        assert len(told) == 1, told


def stopped_there_and_back(old, route):
    with kept.entries(('Judge*', route), ('Alpha', 'codex')) as (_, judge, alpha):
        now = BIN.resolve()

        def release(program_dir):
            stop(judge)
            if program_dir is old:
                assert kept.check(judge, 1) == [] and kept.left(judge)
            configure(judge, program_dir, route)
            start(judge, program_dir)

        def says(command, stopped):
            judge.say(command, control={'command': command, 'args': ''})
            wait(command, lambda: kept.main(judge)['stopped'] == stopped and not kept.live(judge), 40)

        kept.ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=One')
        kept.back(alpha, 'One')
        session = kept.of(judge, 'alpha-net')['id']
        # Stopped here and resumed there: the project serves.
        says('/stop', True)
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


if __name__ == '__main__':
    run([(f'R{n} {old.parent.name} takes over and gives back, {route}',
          lambda old=old, route=route: there_and_back(old, route))
         for n, (old, route) in enumerate(((o, r) for o in OLD for r in ('claude-agent-sdk', 'codex')), 1)]
        + [(f'K{n} {old.parent.name} takes over what a person closed for it, {route}',
            lambda old=old, route=route: kept_there_and_back(old, route))
           for n, (old, route) in enumerate(((o, r) for o in OLD for r in ('claude-agent-sdk', 'codex')), 1)]
        + [(f'S{n} {old.parent.name} and this one share a Stop with the projects, {route}',
            lambda old=old, route=route: stopped_there_and_back(old, route))
           for n, (old, route) in enumerate(((o, r) for o in OLD for r in ('claude-agent-sdk', 'codex')), 1)])
