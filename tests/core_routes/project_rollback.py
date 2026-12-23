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

And the conversations of the projects (#1784): `rollback-check` names what is
open in one and how to leave it, a hand-over to the main conversation clears
it, the earlier entry then answers all alone, and this release finds the
project's history and dossier as they were.
"""
import json
import pathlib
import subprocess
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import project_conversations as own  # noqa: E402
import routes  # noqa: E402
from harness import run  # noqa: E402
from j_direct import child  # noqa: E402
from j_files import BIN, wait  # noqa: E402
from project_checks import CRITERION, entries, given, prompts, running, works_for  # noqa: E402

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
    with entries(('Alpha', route)) as (project, node):
        works_for(node)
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
        listed = json.loads((node.root / 'entry.json').read_text())['projects_registry']
        configure(node, old, route, projects_registry=None)
        start(node, old)
        wait('the cut answer from the earlier entry', lambda: 'two' in given(node), 60)
        node.say('Third [fixture:reply=three]')
        wait('its own answer', lambda: 'three' in given(node), 60)
        stop(node)
        configure(node, BIN.resolve(), route, projects_registry=listed)
        start(node, BIN.resolve())
        works_for(node)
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


def check(node):
    done = subprocess.run([str(BIN / 'daimon-entry'), 'rollback-check', str(node.root / 'entry.json')],
                          capture_output=True, text=True, timeout=60)
    assert done.returncode in (0, 1), done
    return done.returncode, json.loads(done.stdout).get('blockers', done.stdout)


def projects_there_and_back(old, route):
    with own.entries(('Judge*', route), ('Alpha', 'codex')) as (_, judge, alpha):
        own.ask(alpha, 'Judge', 'alpha-net', 'reply=First')
        own.back(alpha, 'First')
        session = own.of(judge, 'alpha-net')['id']
        own.ask(alpha, 'Judge', 'alpha-net', 'slow=3000+reply=Second')
        wait('the ruling', lambda: own.live(judge) == {f'{judge.key}#alpha-net'}, 40)
        stop(judge)
        code, blockers = check(judge)
        named = [b for b in blockers if b.startswith('project alpha-net has open work')]
        assert code == 1 and len(named) == 1 and 'project_place' in named[0] and '/stop' in named[0], blockers
        assert any('`project_conversations`' in b for b in blockers), blockers
        start(judge, BIN.resolve())
        assert own.operator(judge, 'here').returncode == 0
        own.back(alpha, 'Second')
        own.rest(judge)
        stop(judge)
        path = judge.root / 'entry.json'
        listed = json.loads(path.read_text())
        kept = {k: listed[k] for k in ('projects_registry', 'project_conversations')}
        configure(judge, old, route, **dict.fromkeys(kept))
        assert check(judge) == (0, []), check(judge)
        start(judge, old)
        judge.say('Third [fixture:reply=three]')
        wait('its own answer', lambda: 'three' in given(judge), 60)
        own.rest(alpha)
        alpha.say('Ask [fixture:consult=Judge,consulted_do=reply=Fourth]')
        own.back(alpha, 'Fourth')
        stop(judge)
        configure(judge, BIN.resolve(), route, **kept)
        start(judge, BIN.resolve())
        own.ask(alpha, 'Judge', 'alpha-net', 'reply=Fifth')
        own.back(alpha, 'Fifth')
        r = own.of(judge, 'alpha-net')
        seen = '\n'.join(own.texts(r))
        assert r['id'] == session and all(f'reply={t}' in seen for t in ('First', 'Second', 'Fifth')), seen
        dossier = own.tool(judge, 'dossier', 'project:alpha-net')
        for once in ('First', 'Second', 'Fifth'):
            assert dossier.count(f'→ {once}') == 1, dossier
        for once in ('First', 'Second', 'Fourth', 'Fifth'):
            assert len([o for o in alpha.observe()['originals'] if o['text'].startswith(once)]) == 1, once


if __name__ == '__main__':
    run([(f'R{n} {old.parent.name} takes over and gives back, {route}',
          lambda old=old, route=route: there_and_back(old, route))
         for n, (old, route) in enumerate(((o, r) for o in OLD for r in ('claude-agent-sdk', 'codex')), 1)]
        + [(f'C{n} {old.parent.name} takes over the conversations of the projects and gives them back, {route}',
            lambda old=old, route=route: projects_there_and_back(old, route))
           for n, (old, route) in enumerate(((o, r) for o in OLD for r in ('claude-agent-sdk', 'codex')), 1)])
