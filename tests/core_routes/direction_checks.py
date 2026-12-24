#!/usr/bin/env python3
"""What directs a conversation comes back after a compaction (#1914):
production entries sharing one flag store, with the real Claude and Codex
adapters over their native fixtures and a fake Bot API.

D1. the goal, the role and the files to resume from change after the session
    started; Claude compacts in the middle of a turn, and has them as they are
    then, with the person's words, before its model goes on; the receipt says
    so. The next prompt does not repeat them.
D2. the same with Codex.
D3. a commissioned conversation that compacts has the request it works on, and
    its answer arrives. Claude and Codex.
D4. an entry that starts again gives the session it resumes the files as they
    are then, once, with its next prompt. Claude and Codex.

usage: direction_checks.py <daimon-test-entry> <daimon-reference-adapter> [OLD_BIN...]
(daimon-entry, daimon-engine-flag and the adapters are taken from beside them)

Each OLD_BIN holds an earlier release's daimon-entry, daimon-engine-flag and
adapters, for one more case by hand: `rollback-check` names the setting to
remove; the earlier entry then opens the store of a conversation that compacted
and works on, and this release takes it back.
"""
import contextlib
import json
import pathlib
import subprocess
import sys
import tempfile
import urllib.request

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import routes  # noqa: E402
from harness import FakeBot, run  # noqa: E402
from j_direct import answers, child  # noqa: E402
from j_files import BIN, wait  # noqa: E402

OLD = [pathlib.Path(p).resolve() for p in sys.argv[3:]]
ROUTES = ('claude-agent-sdk', 'codex')


@contextlib.contextmanager
def entries(route, *names):
    """The files that direct them, and an entry per name."""
    from j_direct import Node  # here, where the catalog's check reads which entry a case runs
    with tempfile.TemporaryDirectory(prefix='core-direction-') as tmp:
        root, bot, nodes = pathlib.Path(tmp), FakeBot(), []
        role, plan = root / 'ROLE.md', root / 'PLAN.md'
        role.write_text('Integrate, first version.')
        plan.write_text('Step one')
        served = type('Served', (Node,), {
            'harness': route, 'adapter': routes.entry_adapter(BIN.resolve(), route),
            'more': {'direction': {'role': str(role), 'resume': [str(plan), str(root / 'GONE.md')]}}})
        try:
            for n, name in enumerate(names):
                nodes.append(served(root / name.lower(), bot, root / 'flag.sqlite', 8 + n, name))
            yield role, plan, *nodes
        finally:
            for n in nodes:
                n.close()
            bot.close()


def records(node):
    """What the native sessions of an entry were given."""
    found = []
    for path in sorted(node.root.rglob('native-*.json')):
        with contextlib.suppress(ValueError):
            found.append(json.loads(path.read_text()))
    return found


def prompt(node, words):
    """The one prompt with these words."""
    [found] = [h['text'] for r in records(node) for h in r['history'] if words in h['text']]
    return found


def restored(node):
    """What the hooks after a compaction gave its native sessions."""
    return ['\n'.join(r['parts']) for rec in records(node) for r in rec.get('restored', [])]


def conversation(node):
    [c] = node.observe()['conversations']
    return c


def running(node):
    return any(t['state'] == 'running' for t in node.observe()['turns'])


def answered(node, words, does=''):
    """Says it, and waits for its answer and the end of the turn."""
    node.say(f'{words} [fixture:{does}reply=about {words}]')
    wait(f'the answer to {words}', lambda: any(
        d['kind'] == 'answer' and d['text'].startswith(f'about {words}') for d in node.observe()['deliveries']), 60)
    wait('its rest', lambda: not running(node))


def sets_goal(node, objective):
    """The person sets the goal while a turn runs, and pauses it: no
    continuation comes between."""
    for args, status in ((objective, 'active'), ('pause', 'paused')):
        node.say(f'/goal {args}', control={'command': '/goal', 'args': args})
        wait(f'the goal {status}', lambda: [
            g for g in node.observe()['goals'] if g['objective'] == objective and g['status'] == status])


def aims(node, objective):
    node.say(f'Meanwhile {objective} [fixture:slow=3000,reply=done]')
    wait('the turn', lambda: running(node))
    sets_goal(node, objective)
    wait('its rest', lambda: not running(node), 40)


def at_once(route):
    with entries(route, 'Alpha') as (role, plan, alpha):
        answered(alpha, 'Set it up')
        aims(alpha, 'Ship the first stage')
        aims(alpha, 'Ship the second stage')
        role.write_text('Integrate, second version.')
        plan.write_text('Step two')
        answered(alpha, 'Go on', 'compact=ask,')
        [text] = restored(alpha)
        for says in ('Integrate, second version.', 'Step two', str(plan), 'sha256:', 'GONE.md could not be read',
                     'Ship the second stage', 'Set it up'):
            assert says in text, (says, text)
        assert 'first version' not in text and 'Step one' not in text, text
        assert 'Goal at revision' in text and 'Ship the first stage' not in text.partition('Last exchanges')[0], text
        # The fixture had it before it went on, so before it answered.
        c = conversation(alpha)
        [receipt] = c['restorations']
        assert c['compacted'] is None and receipt['route'] == 'at_once', c
        assert len(receipt['files']) == 3 and len(receipt['gaps']) == 1 and receipt['bytes'] >= len(text.encode()), receipt
        with urllib.request.urlopen(alpha.status + '/v1/health', timeout=10) as r:
            [health] = json.loads(r.read())['compactions']
        assert health['at_once'] and health['last'] == receipt and not health['pending_since'] and not health['not_given'], health
        print(f'    {route}: {receipt["bytes"]} bytes given back', flush=True)
        answered(alpha, 'What is left')
        assert 'Gateway record' not in prompt(alpha, 'What is left')


def commissioned():
    for route in ROUTES:
        with entries(route, 'Alpha', 'Beta') as (role, _, alpha, beta):
            answered(alpha, 'Set it up')
            answered(beta, 'Set it up')
            role.write_text('Build, as it is now.')
            alpha.say('Judge the second way [fixture:consult=Beta,consulted_do=compact=ask+reply=It holds]')
            [back] = wait('the answer at Alpha', lambda: answers(alpha, 'Beta') or answers(alpha, beta.key), 60)
            assert 'It holds' in back['text'], back
            [text] = restored(beta)
            works_on = text.partition('This turn works on request ')[2].partition('- Your role here')[0]
            assert 'Judge the second way' in works_on and 'Build, as it is now.' in text, text


def restarted():
    for route in ROUTES:
        with entries(route, 'Alpha') as (role, _, alpha):
            answered(alpha, 'Set it up')
            role.write_text('Integrate, third version.')
            alpha.restart()
            answered(alpha, 'And now')
            text = prompt(alpha, 'And now')
            assert 'Integrate, third version.' in text and 'started again' in text, text
            assert 'compacted this conversation' not in text, text
            [receipt] = conversation(alpha)['restorations']
            assert (receipt['cause'], receipt['route']) == ('restarted', 'next_prompt'), receipt
            answered(alpha, 'And then')
            assert 'Integrate' not in prompt(alpha, 'And then')


def started(node, program_dir, route, direction):
    """The entry again, with the binaries of a release."""
    node.entry.kill()
    node.entry.wait(10)
    path, ready = node.root / 'entry.json', node.root / 'ready.json'
    config = {**json.loads(path.read_text()), 'adapter': routes.entry_adapter(program_dir, route), 'direction': direction}
    path.write_text(json.dumps({k: v for k, v in config.items() if v is not None}))
    ready.unlink(missing_ok=True)
    with open(node.root / 'entry.log', 'ab') as log:
        node.entry = child([str(program_dir / 'daimon-entry'), str(path)], stdout=log, stderr=log)
    node.procs.append(node.entry)
    wait('the entry', lambda: ready.exists() and ready.read_text().strip(), 60)
    node.status = 'http://' + json.loads(ready.read_text())['status']


def there_and_back(old, route):
    with entries(route, 'Alpha') as (_, _, alpha):
        answered(alpha, 'First', 'compact=ask,')
        assert conversation(alpha)['restorations']
        check = subprocess.run([str(BIN / 'daimon-entry'), 'rollback-check', str(alpha.root / 'entry.json')],
                               capture_output=True, text=True, timeout=60)
        assert check.returncode == 1 and 'direction' in check.stdout, check.stdout + check.stderr
        started(alpha, old, route, None)
        answered(alpha, 'Second')
        started(alpha, BIN.resolve(), route, alpha.more['direction'])
        answered(alpha, 'Third', 'compact=ask,')
        assert 'Integrate, first version.' in restored(alpha)[-1], restored(alpha)
        for words in ('First', 'Second', 'Third'):
            prompt(alpha, f'{words} [fixture')


if __name__ == '__main__':
    run([('D1 Claude has the direction of now back after a compaction, before its model goes on',
          lambda: at_once('claude-agent-sdk')),
         ('D2 Codex has the direction of now back after a compaction, before its model goes on', lambda: at_once('codex')),
         ('D3 a commissioned conversation that compacts has its request and its role back', commissioned),
         ('D4 a session that is started again has the files as they are now, once', restarted),
         *((f'D5 {old.parent.name} takes over and gives back, {route}', lambda old=old, route=route: there_and_back(old, route))
           for old in OLD for route in ROUTES)])
