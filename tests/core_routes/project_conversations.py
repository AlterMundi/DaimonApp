#!/usr/bin/env python3
"""A conversation of its own for each project (#1784): production entries with
the real Claude and Codex adapters over their native fixtures, two projects
with a repository each, one list for every entry and a fake Bot API.

S1. two projects asked at once of two arbiters, one on Claude and one on
    Codex: a session per project in each, nothing of one project in the
    other's, the main conversation usable meanwhile, and one project's guide
    changing under its rulings. A second round finds the first, the index
    tells both, and each arbiter reads the other's rulings.
S2. a Stop in the middle of a ruling stops the projects' conversations with
    the main one, and the next request goes on in the same session.
S3. a restart in the middle of a ruling: it is given once, in the same
    session, with its dossier.
S4. a compaction in the middle of a ruling: the guide is given again whole
    with the dossier, and the record says it was read again.
S5. a project with no guide of its own: the gap is told to whoever rules.
S6. a person writes about a project in the main conversation: their words go
    to the project's own, literally, and its answer comes back there.
S7. more requests than turns at once: the rest wait, none is lost.
S8. a project is handed to the main conversation by the operator's command
    and given back: what waited is answered there, and its own has its
    history again.

usage: project_conversations.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry, daimon-engine-flag and the adapters are taken from beside them)
"""
import contextlib
import json
import pathlib
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
from harness import FakeBot, run  # noqa: E402
from j_files import BIN, wait  # noqa: E402
from project_checks import CRITERION, Project, given, records, restored, served_by  # noqa: E402

BOTH = ('claude-agent-sdk', 'codex')
OTHER = 'Judge what is of the second.'


class Projects:
    """Two projects of one list, with a directory for their dossiers."""

    def __init__(self, root):
        self.one, self.two = Project(root / 'one'), Project(root / 'two')
        self.two.write({'docs/criteria/one.md': OTHER + '\n'})
        self.dossiers = root / 'dossiers'
        self.dossiers.mkdir()
        [a] = json.loads(self.one.list.read_text())['projects']
        [b] = json.loads(self.two.list.read_text())['projects']
        b |= {'id': 'beta-net', 'aliases': []}
        for p in (a, b):
            p['dossier'] = str(self.dossiers / p['id'])
        self.list = self.one.list
        self.list.write_text(json.dumps({'schema': 'daimon.projects/v1', 'projects': [a, b]}))


@contextlib.contextmanager
def entries(*served, parallel=3):
    """The projects, and an entry per (name, route); one whose name ends in
    `*` keeps a conversation per project."""
    from j_direct import Node  # here, where the catalog's check reads which entry a case runs
    tmp = tempfile.TemporaryDirectory(prefix='core-projects-')
    root, bot, nodes = pathlib.Path(tmp.name), FakeBot(), []
    try:
        projects = Projects(root / 'projects')
        for n, (name, route) in enumerate(served):
            kind, own, name = served_by(route, projects), name.endswith('*'), name.rstrip('*')
            assert issubclass(kind, Node), 'every case runs the production entry'
            if own:
                secret = root / f'{name.lower()}.secret'
                secret.write_text('s' * 40)
                secret.chmod(0o600)
                kind.more = kind.more | {'project_conversations': {'parallel': parallel}, 'control_secret': str(secret)}
            nodes.append(kind(root / name.lower(), bot, root / 'flag.sqlite', 8 + n, name))
        yield projects, *nodes
    finally:
        for n in nodes:
            n.close()
        bot.close()
        tmp.cleanup()


def views(node):
    return {p['project']: p for p in node.observe()['projects']}


def native(node, conversation):
    """The native record of a conversation's session now."""
    view = node.observe()
    [c] = [p for p in view['projects'] if p['conversation'] == conversation] or view['conversations']
    [r] = [r for r in records(node) if r['id'] == c['native_session']]
    return r


def of(node, project):
    return native(node, f'{node.key}#{project}')


def texts(record):
    return [h['text'] for h in record['history']]


def live(node):
    return {t['conversation'] for t in node.observe()['turns'] if t['state'] == 'running'}


def rest(node):
    wait('its rest', lambda: not live(node), 60)


def ask(node, to, about, do, words='Judge it'):
    """The conversation asks another one about a project, in a turn."""
    rest(node)
    before = len(node.observe()['consultations'])
    node.say(f'{words} [fixture:consult={to},about={about},consulted_do={do}]')
    wait('the question', lambda: len(node.observe()['consultations']) > before, 40)


def back(node, text):
    """What came back with these words, once."""
    def come():
        return [o['text'] for o in node.observe()['originals']
                if '\n' + text in '\n' + o['text'] and o['author']['kind'] in ('conversation', 'module')]
    [it] = wait(f'{text!r} back', come, 60)
    return it


def tool(node, name, args=''):
    """The words a tool of the Gateway answers in the main conversation."""
    rest(node)
    before = len(given(node))
    node.say(f'Look [fixture:tool={name},tool_args={args},reply=told]')
    wait('what the tool says', lambda: len(given(node)) > before and not live(node), 40)
    return given(node)[-1]


def operator(node, *args):
    return subprocess.run([str(BIN / 'daimon-entry'), 'projects', str(node.root / 'entry.json'), *args],
                          capture_output=True, text=True, timeout=60)


def at_once():
    with entries(('Judge*', BOTH[0]), ('Arbiter*', BOTH[1]), ('Alpha', BOTH[1])) as (projects, judge, arbiter, alpha):
        arbiters = {'Judge': judge, 'Arbiter': arbiter}
        for name in arbiters:
            for project, short in (('alpha-net', 'a'), ('beta-net', 'b')):
                ask(alpha, name, project, f'slow=9000+reply={name} rules {short}1')
        apart = {n.key: {f'{n.key}#alpha-net', f'{n.key}#beta-net'} for n in arbiters.values()}
        for n in arbiters.values():
            wait('both projects at work', lambda n=n: live(n) == apart[n.key], 40)
        # The main conversation answers a person meanwhile.
        for n in arbiters.values():
            n.say('Hello [fixture:reply=I am here]')
        wait('the main conversations', lambda: all('I am here' in given(n) for n in arbiters.values()), 20)
        assert all(live(n) & apart[n.key] for n in arbiters.values()), 'the rulings ended before the main one answered'
        projects.one.write({'docs/criteria/one.md': 'Judge the second way.\n'})
        for name in arbiters:
            assert 'NOT CURRENT' in back(alpha, f'{name} rules a1'), name
            text = back(alpha, f'{name} rules b1')
            assert 'current at its return' in text, text
        for n in arbiters.values():
            one, two, main = of(n, 'alpha-net'), of(n, 'beta-net'), native(n, n.key)
            assert len({one['id'], two['id'], main['id']}) == 3
            for r, has, never in ((one, CRITERION, (OTHER, 'b1')), (two, OTHER, (CRITERION, 'a1')),
                                  (main, 'Hello', (CRITERION, OTHER, 'a1', 'b1'))):
                seen = '\n'.join(texts(r))
                assert has in seen and not any(t in seen for t in never), (has, seen)
            assert len(n.observe()['conversations']) == 1
        # The second round finds the first.
        for name, n in arbiters.items():
            ask(alpha, name, 'alpha-net', f'reply={name} rules a2')
            assert 'current at its return' in back(alpha, f'{name} rules a2')
            r = of(n, 'alpha-net')
            assert len(texts(r)) == 2 and 'Judge the second way.' in texts(r)[1], texts(r)
            index = tool(n, 'project_index')
            for says in (f'{name} rules a2', f'{name} rules b1', 'alpha-net', 'beta-net'):
                assert says in index, (says, index)
        # Each reads the other's, and people read both.
        for name, n in arbiters.items():
            other = next(o for o in arbiters if o != name)
            files = projects.dossiers / 'alpha-net'
            wait('the files', lambda other=other, files=files: f'{other} rules a2' in (files / f'{other}.md').read_text(), 20)
            text = tool(n, 'dossier', f'project:alpha-net+of:{other}')
            assert f'{other} rules a1' in text and f'{other} rules a2' in text and f'{name} rules' not in text, text
            month = '\n'.join(p.read_text() for p in files.glob(f'{name}.2*.md'))
            assert f'{name} rules a1' in month and 'guide at revision' in month, month


def stopped(route):
    with entries(('Judge*', route), ('Alpha', BOTH[1])) as (_, judge, alpha):
        ask(alpha, 'Judge', 'alpha-net', 'reply=First')
        back(alpha, 'First')
        session = of(judge, 'alpha-net')['id']
        ask(alpha, 'Judge', 'alpha-net', 'slow=20000+reply=Never')
        wait('the ruling', lambda: live(judge) == {f'{judge.key}#alpha-net'}, 40)
        judge.say('/stop', control={'command': '/stop', 'args': ''})
        wait('all of it at rest', lambda: not live(judge) and views(judge)['alpha-net']['stopped'], 30)
        assert judge.observe()['conversations'][0]['stopped']
        judge.say('/resume', control={'command': '/resume', 'args': ''})
        wait('both go on', lambda: not views(judge)['alpha-net']['stopped']
             and not judge.observe()['conversations'][0]['stopped'], 30)
        ask(alpha, 'Judge', 'alpha-net', 'reply=Second')
        back(alpha, 'Second')
        r = of(judge, 'alpha-net')
        assert r['id'] == session and 'reply=First' in '\n'.join(texts(r)), r
        assert not any('Never' in o['text'] for o in alpha.observe()['originals'] if o['author']['kind'] == 'conversation')


def restarted(route):
    with entries(('Judge*', route), ('Alpha', BOTH[1])) as (_, judge, alpha):
        ask(alpha, 'Judge', 'alpha-net', 'reply=First')
        back(alpha, 'First')
        session = of(judge, 'alpha-net')['id']
        ask(alpha, 'Judge', 'alpha-net', 'slow=3000+reply=Second')
        wait('the ruling', lambda: live(judge) == {f'{judge.key}#alpha-net'}
             and len(texts(of(judge, 'alpha-net'))) == 2, 40)
        time.sleep(0.5)
        judge.restart()
        back(alpha, 'Second')
        rest(judge)
        r = of(judge, 'alpha-net')
        assert r['id'] == session and sum('reply=Second' in t for t in texts(r)) == 1, texts(r)
        dossier = tool(judge, 'dossier', 'project:alpha-net')
        assert dossier.count('→ First') == 1 and dossier.count('→ Second') == 1, dossier


def compacted(route):
    with entries(('Judge*', route), ('Alpha', BOTH[1])) as (projects, judge, alpha):
        ask(alpha, 'Judge', 'alpha-net', 'reply=First')
        back(alpha, 'First')
        ask(alpha, 'Judge', 'alpha-net', 'compact=ask+reply=Second')
        back(alpha, 'Second')
        [text] = restored(judge)
        head = projects.one.head()
        for says in (CRITERION, 'The first stage.', head, 'First', 'Dossier of project alpha-net'):
            assert says in text, (says, text)
        assert OTHER not in text, text
        dossier = tool(judge, 'dossier', 'project:alpha-net')
        assert f'and again at {head} after a compaction' in dossier, dossier


def no_guide():
    with entries(('Judge*', BOTH[0]), ('Alpha', BOTH[1])) as (projects, judge, alpha):
        projects.one.git('rm', '-q', '-r', 'NORTE.md', 'docs')
        projects.one.commit()
        ask(alpha, 'Judge', 'alpha-net', 'reply=By the general questions')
        back(alpha, 'By the general questions')
        [first] = texts(of(judge, 'alpha-net'))
        seed = of(judge, 'alpha-net').get('seed') or ''
        assert 'NORTE.md' in first and 'Where it has none, say so' in first + seed, (first, seed)


def told(route):
    with entries(('Judge*', route)) as (_, judge):
        judge.say('Hold the second door [fixture:tool=project_tell,tool_args=project:alpha-net,reply=Passed on]')
        [answer] = wait('its answer', lambda: [
            o for o in judge.observe()['originals'] if o['author']['kind'] == 'conversation'
            and o['conversation'] == judge.key], 60)
        rest(judge)
        [prompt] = texts(of(judge, 'alpha-net'))
        assert 'Hold the second door' in prompt and CRITERION in prompt, prompt
        dossier = tool(judge, 'dossier', 'project:alpha-net')
        assert '> Hold the second door' in dossier, (answer, dossier)


def crowded():
    with entries(('Judge*', BOTH[1]), ('Alpha', BOTH[1]), ('Gamma', BOTH[1]), parallel=1) as (_, judge, alpha, gamma):
        ask(alpha, 'Judge', 'alpha-net', 'slow=4000+reply=One')
        wait('the first', lambda: live(judge), 40)
        ask(gamma, 'Judge', 'beta-net', 'reply=Two')
        waits = wait('why the second waits', lambda: (views(judge).get('beta-net') or {}).get('waits_for'), 20)
        assert '1 turns of this being run already' in waits and len(live(judge)) == 1, waits
        back(alpha, 'One')
        back(gamma, 'Two')


def handed(route):
    with entries(('Judge*', route), ('Alpha', BOTH[1])) as (_, judge, alpha):
        ask(alpha, 'Judge', 'alpha-net', 'slow=4000+reply=First')
        wait('the ruling', lambda: live(judge) == {f'{judge.key}#alpha-net'}, 40)
        ask(alpha, 'Judge', 'alpha-net', 'reply=Second')
        wait('the second waits', lambda: views(judge)['alpha-net']['queued'] == 1, 20)
        done = operator(judge, 'here', 'alpha-net')
        assert done.returncode == 0 and 'main conversation' in done.stdout, done
        back(alpha, 'First')
        back(alpha, 'Second')
        assert any('reply=Second' in t and CRITERION in t for t in texts(native(judge, judge.key)))
        assert views(judge)['alpha-net']['here']
        assert operator(judge, 'own', 'alpha-net').returncode == 0
        ask(alpha, 'Judge', 'alpha-net', 'reply=Third')
        back(alpha, 'Third')
        own = '\n'.join(texts(of(judge, 'alpha-net')))
        assert 'reply=First' in own and 'reply=Third' in own and 'reply=Second' not in own, own
        for bad in (('here', 'nobody-net'), ('there',)):
            assert operator(judge, *bad).returncode == 1, bad


def stopped_on_each():
    for route in BOTH:
        stopped(route)


def restarted_on_each():
    for route in BOTH:
        restarted(route)


def compacted_on_each():
    for route in BOTH:
        compacted(route)


def told_on_each():
    for route in BOTH:
        told(route)


def handed_on_each():
    for route in BOTH:
        handed(route)


if __name__ == '__main__':
    run([('S1 two projects at once in two arbiters, without mixing', at_once),
         ('S2 a Stop reaches the conversations of the projects', stopped_on_each),
         ('S3 a restart in the middle of a ruling', restarted_on_each),
         ('S4 a compaction in the middle of a ruling', compacted_on_each),
         ('S5 a project with no guide of its own', no_guide),
         ("S6 a person's words go to the project's own conversation", told_on_each),
         ('S7 more requests than turns at once', crowded),
         ('S8 a project worked in the main conversation and back', handed_on_each)])
