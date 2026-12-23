#!/usr/bin/env python3
"""The project travels with the work (#1914): production entries sharing one
flag store and one list of projects, with the real Claude and Codex adapters
over their native fixtures, a project with a repository of its own and a fake
Bot API.

P1. a request about a project reaches Claude with the guide the project
    declares, at one commit; its subagent has it too; the answer says the
    revision and that it is current.
P2. the same, asked of Codex.
P3. the guide changes while a turn runs, and again while the process is down
    in the middle of one: each time the result goes back once with the new
    guide and only the reassessed answer is delivered. Claude and Codex.
P4. a commit that touches nothing of the guide, a file nobody links, a
    hostile settings file and a symbolic link: the result is not given back,
    and nothing of them is run or read.
P5. a request that names a project nobody lists is answered at once with the
    known ones.
P6. a compaction in the middle of a request: the whole guide is given again
    before the answer leaves.

usage: project_checks.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry, daimon-engine-flag and the adapters are taken from beside them)
"""
import contextlib
import json
import os
import pathlib
import sqlite3
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import routes  # noqa: E402
from harness import FakeBot, run  # noqa: E402
from j_direct import Node, answers, asked, flag_cli, rows  # noqa: E402
from j_files import BIN, CHAT, wait  # noqa: E402

CRITERION = 'Judge the first way.'


class Project:
    """The project's own repository, a clone the host reads it from, and the
    owner's list."""

    def __init__(self, root):
        self.root, self.origin = root, root / 'origin'
        self.origin.mkdir(parents=True)
        self.git('init', '--quiet', '-b', 'main')
        self.write({'AGENTS.md': 'Work with care.\n',
                    'NORTE.md': '# Map\n\nWhat governs: [Now](docs/plan.md#now).\nJudged by [one](docs/criteria/one.md).\n',
                    'docs/plan.md': '# Plan\n\nLong history.\n\n## Now\n\nThe first stage.\n',
                    'docs/criteria/one.md': CRITERION + '\n', 'src/code.py': 'pass\n'})
        subprocess.run(['git', 'clone', '--quiet', str(self.origin), str(root / 'source')], check=True)
        self.list = root / 'projects.json'
        self.list.write_text(json.dumps({'schema': 'daimon.projects/v1', 'projects': [{
            'id': 'alpha-net', 'aliases': ['The Net'], 'repository': str(self.origin), 'ref': 'main',
            'source': str(root / 'source')}]}))
        self.list.chmod(0o600)

    def git(self, *args):
        return subprocess.run(['git', '-c', 'user.name=t', '-c', 'user.email=t@example.invalid', '-C', str(self.origin),
                               *args], check=True, capture_output=True, text=True).stdout.strip()

    def write(self, files):
        """One commit with these files; its id."""
        for path, text in files.items():
            at = self.origin / path
            at.parent.mkdir(parents=True, exist_ok=True)
            at.write_text(text)
        return self.commit()

    def commit(self):
        self.git('add', '-A')
        self.git('commit', '--quiet', '-m', 'x')
        return self.head()

    def head(self):
        return self.git('rev-parse', 'HEAD')


def served_by(route, project):
    """A production entry with a route's real adapter over its fixture."""
    return type('Served', (Node,), {
        'harness': route, 'adapter': routes.entry_adapter(BIN.resolve(), route),
        'more': {'projects_registry': str(project.list)}})


@contextlib.contextmanager
def entries(*served):
    """The project, and an entry per (name, route)."""
    tmp = tempfile.TemporaryDirectory(prefix='core-project-')
    root, bot, nodes = pathlib.Path(tmp.name), FakeBot(), []
    try:
        project = Project(root / 'project')
        for n, (name, route) in enumerate(served):
            nodes.append(served_by(route, project)(root / name.lower(), bot, root / 'flag.sqlite', 8 + n, name))
        yield project, *nodes
    finally:
        for n in nodes:
            n.close()
        bot.close()
        tmp.cleanup()


def records(node):
    """What the native sessions of an entry were given."""
    found = []
    for path in sorted(node.root.rglob('native-*.json')):
        with contextlib.suppress(ValueError):
            found.append(json.loads(path.read_text()))
    return found


def prompts(node):
    return [h['text'] for r in records(node) for h in r['history']]


def subagents(node):
    return [s for r in records(node) for s in r.get('subagents', [])]


def running(node):
    return any(t['state'] == 'running' for t in node.observe()['turns'])


def given(node, kind='answer'):
    """What the person was given."""
    return [d['text'] for d in node.observe()['deliveries']
            if d['kind'] == kind and d['destination']['surface'] == 'telegram']


def asks(route, asker):
    with entries(('Alpha', asker), ('Beta', route)) as (project, alpha, beta):
        head = project.head()
        alpha.say('Ask [fixture:consult=Beta,about=the net,consulted_do=subagent+reply=It goes]')
        [o] = wait('the request at Beta', lambda: asked(beta))
        assert o['text'].startswith('[project: alpha-net]\n'), o
        [back] = wait('the answer at Alpha', lambda: answers(alpha, 'Beta') or answers(alpha, beta.key), 40)
        says = f'[Project alpha-net, guide at revision {head}: current at its return.]'
        assert 'It goes' in back['text'] and says in back['text'], back['text']
        [prompt] = prompts(beta)
        for text in ('Work with care.', 'The first stage.', CRITERION, head):
            assert prompt.count(text) >= 1, (text, prompt)
        assert 'Long history.' not in prompt, prompt
        [sub] = subagents(beta)
        assert sub and head in sub and 'The first stage.' in sub and len(sub) < 10_000, sub
        # Whoever asked does not work for it: told where it is, not given it.
        wait('the turn of the answer', lambda: any(says in p for p in prompts(alpha)))
        assert not any(CRITERION in p for p in prompts(alpha)), prompts(alpha)


def works_for(node):
    node.say('Work on it [fixture:works_for=The Net,reply=set]')
    wait('the project set', lambda: any(t.startswith('set') for t in given(node)))


def changes(route):
    with entries(('Alpha', route)) as (project, node):
        works_for(node)
        node.say('Judge [fixture:slow=2500,reply=judged]')
        wait('the turn', lambda: running(node) and any(CRITERION in p for p in prompts(node)))
        project.write({'docs/criteria/one.md': 'Judge the second way.\n'})
        wait('the reassessed answer', lambda: 'judged' in given(node), 40)
        with_second = [p for p in prompts(node) if 'Judge the second way.' in p]
        assert len(with_second) == 1 and 'held, not delivered' in with_second[0], with_second
        assert 'docs/criteria/one.md' in with_second[0], with_second
        assert given(node).count('judged') == 1 and not given(node, 'notice'), node.observe()['deliveries']
        # The process ends in the middle of a turn, and the guide moves.
        node.say('Again [fixture:slow=2500,reply=again]')
        wait('the second turn', lambda: running(node) and any('Again' in p for p in prompts(node)))
        time.sleep(0.5)
        node.entry.kill()
        node.entry.wait(10)
        head = project.write({'docs/criteria/one.md': 'Judge the third way.\n'})
        node.start()
        wait('the answer after the restart', lambda: 'again' in given(node), 60)
        third = [p for p in prompts(node) if 'Judge the third way.' in p]
        assert third and head in third[0], prompts(node)
        assert given(node).count('again') == 1, given(node)
        last = [t for t in node.observe()['turns'] if t.get('project')][-1]
        assert last['project']['revision'] == head and last['project']['at_return']['state'] == 'current', last


def unrelated():
    with entries(('Alpha', 'claude-agent-sdk')) as (project, node):
        ran = project.root / 'ran'
        hook = {'type': 'command', 'command': f'touch {ran}'}
        project.write({'.claude/settings.json': json.dumps({'hooks': {'SessionStart': [{'hooks': [hook]}]}}),
                       'docs/secret.md': 'Nobody links this.\n'})
        os.symlink('../secret.md', project.origin / 'docs/criteria/two.md')
        project.write({'NORTE.md': (project.origin / 'NORTE.md').read_text() + 'And [two](docs/criteria/two.md).\n'})
        works_for(node)
        node.say('Judge [fixture:slow=2500,reply=judged]')
        wait('the turn', lambda: running(node) and any(CRITERION in p for p in prompts(node)))
        project.write({'src/code.py': 'raise SystemExit\n', 'docs/secret.md': 'Still nobody.\n',
                       '.claude/settings.json': '{}'})
        wait('the answer', lambda: 'judged' in given(node), 40)
        seen = '\n'.join(prompts(node))
        assert seen.count('Judge [fixture') == 1 and 'held, not delivered' not in seen, seen
        assert 'docs/criteria/two.md, which is a symbolic link' in seen, seen
        for text in ('Nobody links this.', 'SessionStart', 'SystemExit'):
            assert text not in seen, (text, seen)
        assert not ran.exists() and not given(node, 'notice')


def unknown():
    with entries(('Alpha', 'codex')) as (_, node):
        # As the old engine writes a request before it hands it over.
        flag, asker = node.flag_path, f'{CHAT}:7'
        flag_cli(flag, 'assign', asker, 'new')
        body = {'text': '[project: beta-net]\nJudge it.', 'parent': None, 'report_to_topic': False}
        author = {'kind': 'session_request', 'from': asker, 'direct': True, 'consultation': 'x1'}
        with contextlib.closing(sqlite3.connect(flag, timeout=10)) as db, db:
            db.execute('INSERT INTO obligations(id, requester, executor, instruction, author, state, created_at, epoch, content)'
                       " VALUES('q1', ?, ?, 'i1', ?, 'open', 1, '', ?)",
                       (asker, node.key, json.dumps(author), json.dumps(body)))
        [(event, answer)] = wait('the answer', lambda: rows(
            flag, "SELECT event_id, body FROM obligation_events WHERE obligation = 'q1'"))
        text = json.loads(answer)['text']
        assert 'alpha-net' in text and 'Not worked on' in text, (event, text)
        assert not asked(node) and not prompts(node)


def compacted():
    with entries(('Alpha', 'codex'), ('Beta', 'claude-agent-sdk')) as (project, alpha, beta):
        alpha.say('Ask [fixture:consult=Beta,about=alpha-net,consulted_do=compact+reply=It goes]')
        [back] = wait('the answer at Alpha', lambda: answers(alpha, 'Beta') or answers(alpha, beta.key), 40)
        assert 'It goes' in back['text'], back
        whole = [p for p in prompts(beta) if CRITERION in p]
        assert len(whole) == 2 and 'compacted your context' in whole[1], whole


if __name__ == '__main__':
    run([("P1 a request brings its project's guide to Claude", lambda: asks('claude-agent-sdk', 'codex')),
         ("P2 a request brings its project's guide to Codex", lambda: asks('codex', 'claude-agent-sdk')),
         ('P3 a guide that changes under a turn and over a restart',
          lambda: [changes(r) for r in ('claude-agent-sdk', 'codex')]),
         ('P4 what is not the guide changes nothing', unrelated),
         ('P5 a request about a project nobody lists is answered with the known ones', unknown),
         ('P6 a compaction in the middle of a request gives the whole guide again', compacted)])
