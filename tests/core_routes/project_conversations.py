#!/usr/bin/env python3
"""A conversation has one project or none, for good (#1784): production entries
with the real Claude and Codex adapters over their native fixtures, two projects
with a repository each, one list for every entry and a fake Bot API.

C1. two projects asked at once of two arbiters, one on Claude and one on
    Codex: a session for each project in both, nothing of one in the other's,
    the main conversation usable meanwhile, and one project's guide changing
    under its rulings. A second round finds the first, in the same session.
C2. a Stop in the middle of a ruling stops the projects' conversations with
    the main one, and the next request goes on in the same session.
C3. a restart in the middle of a ruling: it is given once, in the same session.
C4. a compaction in the middle of a ruling: that project's guide is given again
    whole, and nothing of the other's.
C5. a project with no guide of its own: the gap is told to whoever rules.
C6. a person writes about a project in the main conversation: their words go to
    the project's own, literally, and its answer comes back there. A request
    that names no project is answered in the main one, and says so.
C7. more requests than turns at once: the rest wait, none is lost.
C8. a project's conversation at rest ends its harness, and its next request
    goes on in the same native session.
C9. the harness no longer has its history: it begins again once, by itself, and
    both the person and whoever asks are told.
C10. the settings give a conversation its first project while a turn is open:
    health and the person are told what holds it, the project can be asked
    meanwhile, and it has it by itself, in a new session. It is for good: with
    another one there, with none, or with no file or one that cannot be read,
    the entry does not open, says why, and the project is still there.
C11. `rollback-check` names the commission that keeps an earlier release from
    taking over. A person closes it with the entry down (`close-projects`):
    whoever asked reads the reason, once, nothing holds the way back any more,
    and the next request goes on in the same session.
C12. `cd` moves the main conversation, and a project's goes after it.
C13. a project's whose harness does not confirm that it follows makes no ruling
    in the old directory: it is tried again, and answers from the new one.
C14. a project's harness runs a command that only its adapter knows of when the
    main conversation moves: it is not ended, what is asked waits and says for
    what, and it follows after it, in the same session.

usage: project_conversations.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry, daimon-engine-flag and the adapters are taken from beside them)
"""
import contextlib
import json
import pathlib
import sqlite3
import subprocess
import sys
import time
import urllib.request

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import project_checks  # noqa: E402
from harness import run  # noqa: E402
from j_files import BIN, wait  # noqa: E402
from project_checks import CRITERION, OTHER, given, records, restored  # noqa: E402

BOTH = ('claude-agent-sdk', 'codex')


@contextlib.contextmanager
def entries(*served, **settings):
    """As `project_checks.entries`; one whose name ends in `*` is an arbiter,
    and has these settings."""
    def of(name, route, more=None):
        return (name.rstrip('*'), route, {**({'arbiter': {}, **settings} if name.endswith('*') else {}), **(more or {})})
    from j_direct import Node  # here, where the catalog's check reads which entry a case runs
    with project_checks.entries(*(of(*s) for s in served)) as (project, *nodes):
        assert all(isinstance(n, Node) for n in nodes), 'every case runs the production entry'
        yield project, *nodes


def views(node):
    return {p['project']: p for p in node.observe()['projects']}


def main(node):
    [c] = node.observe()['conversations']
    return c


def native(node, view):
    """The native record of a conversation's session now."""
    [r] = [r for r in records(node) if r['id'] == view['native_session']]
    return r


def of(node, project):
    return native(node, views(node)[project])


def texts(record):
    return [h['text'] for h in record['history']]


def live(node):
    return {t['conversation'] for t in node.observe()['turns'] if t['state'] == 'running'}


def rest(node):
    """Nothing runs and nothing waits: words said now get a turn of their own,
    as the fixture reads no directive that enters another's."""
    wait('its rest', lambda: not live(node) and not any(
        o['phase']['phase'] in ('queued', 'submitting') and o['conversation'] == node.key
        for o in node.observe()['originals']), 60)


def ask(node, to, about, do, words='Judge it'):
    """The conversation asks another one, in a turn, about a project if any."""
    rest(node)
    before = len(node.observe()['consultations'])
    node.say(f'{words} [fixture:consult={to},{f"about={about}," if about else ""}consulted_do={do}]')
    wait('the question', lambda: len(node.observe()['consultations']) > before, 40)


def returns(node, text):
    return [o['text'] for o in node.observe()['originals']
            if '\n' + text in '\n' + o['text'] and o['author']['kind'] in ('conversation', 'session', 'module')]


def back(node, text):
    """What came back with these words, once."""
    [it] = wait(f'{text!r} back', lambda: returns(node, text), 60)
    return it


def tool(node, name, args=''):
    """The words a tool of the Gateway answers in the main conversation."""
    rest(node)
    before = len(given(node))
    node.say(f'Look [fixture:tool={name},tool_args={args},reply=told]')
    wait('what the tool says', lambda: len(given(node)) > before and not live(node), 40)
    return given(node)[-1]


def health(node):
    with urllib.request.urlopen(node.status + '/v1/health', timeout=10) as r:
        return json.loads(r.read())['projects']


def stop(node):
    node.entry.kill()
    node.entry.wait(10)


def asked_back(node, reads=0, *look):
    """What `rollback-check` says, whole, for a release that says `reads` of itself, 0 before any said it. With nothing that keeps that one from taking
    over, and the entry down, it leaves there what it needs; with `--look` nothing, and the entry may run."""
    done = subprocess.run([str(BIN / 'daimon-entry'), 'rollback-check', str(node.root / 'entry.json'), *(('--for', str(reads)) if reads else ()), *look],
                          capture_output=True, text=True, timeout=60)
    assert done.returncode in (0, 1), done
    return json.loads(done.stdout)


def check(node, reads=0, *look):
    return asked_back(node, reads, *look)['blockers']


def knows_projects(program_dir):
    """Of an earlier release: one from before the projects is not given their work, and what is open of it is waited for."""
    return b'close-projects' in (program_dir / 'daimon-entry').read_bytes()


def left(node):
    """What is there for an earlier release only."""
    with sqlite3.connect(f'file:{node.root}/entry/core.sqlite?mode=ro', uri=True) as db:
        return sorted(db.execute("SELECT kind, id, body FROM docs WHERE kind = 'left_there' OR id LIKE '%!stands'"))


def holds(node):
    """The commission that keeps an earlier release from taking over: one that follows `current` (1, 2) and does not see it; this one (3) does."""
    [named] = check(node, 1)
    assert 'kept for one project' in named and 'commission' in named and named in check(node) and check(node, 2) == [named] and check(node, 3, '--look') == [], named
    return named


@contextlib.contextmanager
def takes_nothing_for_an_earlier_one(at):
    """The core store at `at` refuses that alone, meanwhile."""
    def does(sql):
        with contextlib.closing(sqlite3.connect(at / 'core.sqlite', timeout=30)) as db, db:
            db.execute(sql)
    does("CREATE TRIGGER of_this_test BEFORE INSERT ON docs WHEN NEW.id LIKE '%!stands' BEGIN SELECT RAISE(ABORT, 'full'); END")
    try:
        yield
    finally:
        does('DROP TRIGGER of_this_test')


def close(node, why):
    """By a person, with its entry down."""
    done = subprocess.run([str(BIN / 'daimon-entry'), 'close-projects', str(node.root / 'entry.json'), '--reason', why], capture_output=True, text=True, timeout=60)
    assert done.returncode == 0, done
    return json.loads(done.stdout)['closed']


def at_once():
    with entries(('Judge*', BOTH[0]), ('Arbiter*', BOTH[1]), ('Alpha', BOTH[1])) as (project, judge, arbiter, alpha):
        arbiters = {'Judge': judge, 'Arbiter': arbiter}
        for name in arbiters:
            for about, short in (('alpha-net', 'a'), ('beta-net', 'b')):
                ask(alpha, name, about, f'slow=9000+reply={name} rules {short}1')
        apart = {n.key: {f'{n.key}#alpha-net', f'{n.key}#beta-net'} for n in arbiters.values()}
        for n in arbiters.values():
            wait('both projects at work', lambda n=n: live(n) == apart[n.key], 40)
        # The main conversation answers a person meanwhile.
        for n in arbiters.values():
            n.say('Hello [fixture:reply=I am here]')
        wait('the main conversations', lambda: all('I am here' in given(n) for n in arbiters.values()), 20)
        assert all(live(n) & apart[n.key] for n in arbiters.values()), 'the rulings ended before the main one answered'
        project.write({'docs/criteria/one.md': 'Judge the second way.\n'})
        for name in arbiters:
            assert 'NOT CURRENT' in back(alpha, f'{name} rules a1'), name
            text = back(alpha, f'{name} rules b1')
            assert 'current at its return' in text, text
        for n in arbiters.values():
            one, two, own = of(n, 'alpha-net'), of(n, 'beta-net'), native(n, main(n))
            assert len({one['id'], two['id'], own['id']}) == 3
            for r, has, never in ((one, CRITERION, (OTHER, 'rules b1')), (two, OTHER, (CRITERION, 'rules a1')),
                                  (own, 'Hello', (CRITERION, OTHER, 'rules a1', 'rules b1'))):
                seen = '\n'.join(texts(r))
                assert has in seen and not any(t in seen for t in never), (has, seen)
        # The second round finds the first.
        for name, n in arbiters.items():
            ask(alpha, name, 'alpha-net', f'reply={name} rules a2')
            assert 'current at its return' in back(alpha, f'{name} rules a2')
            r = of(n, 'alpha-net')
            assert len(texts(r)) == 2 and 'Judge the second way.' in texts(r)[1], texts(r)
            told = tool(n, 'project')
            assert 'alpha-net: at rest' in told and 'beta-net: at rest' in told, told
            assert (health(n)['sessions'], len(health(n)['kept'])) == (2, 2), health(n)


def stopped(route):
    with entries(('Judge*', route), ('Alpha', BOTH[1])) as (_, judge, alpha):
        ask(alpha, 'Judge', 'alpha-net', 'reply=First')
        back(alpha, 'First')
        session = of(judge, 'alpha-net')['id']
        ask(alpha, 'Judge', 'alpha-net', 'slow=20000+reply=Never')
        wait('the ruling', lambda: live(judge) == {f'{judge.key}#alpha-net'}, 40)
        judge.say('/stop', control={'command': '/stop', 'args': ''})
        wait('all of it at rest', lambda: not live(judge) and views(judge)['alpha-net']['stopped'], 30)
        assert main(judge)['stopped']
        judge.say('/resume', control={'command': '/resume', 'args': ''})
        wait('both go on', lambda: not views(judge)['alpha-net']['stopped'] and not main(judge)['stopped'], 30)
        ask(alpha, 'Judge', 'alpha-net', 'reply=Second')
        back(alpha, 'Second')
        r = of(judge, 'alpha-net')
        assert r['id'] == session and 'reply=First' in '\n'.join(texts(r)), r
        assert not returns(alpha, 'Never')


def restarted(route):
    with entries(('Judge*', route), ('Alpha', BOTH[1])) as (_, judge, alpha):
        ask(alpha, 'Judge', 'alpha-net', 'reply=First')
        back(alpha, 'First')
        session = of(judge, 'alpha-net')['id']
        ask(alpha, 'Judge', 'alpha-net', 'slow=3000+reply=Second')
        wait('the ruling', lambda: live(judge) == {f'{judge.key}#alpha-net'}
             and len(texts(of(judge, 'alpha-net'))) == 2, 40)
        judge.restart()
        back(alpha, 'Second')
        rest(judge)
        r = of(judge, 'alpha-net')
        assert r['id'] == session and sum('reply=Second' in t for t in texts(r)) == 1, texts(r)


def compacted(route):
    with entries(('Judge*', route), ('Alpha', BOTH[1])) as (project, judge, alpha):
        for about in ('alpha-net', 'beta-net'):
            ask(alpha, 'Judge', about, f'reply=First of {about}')
            back(alpha, f'First of {about}')
        ask(alpha, 'Judge', 'alpha-net', 'compact=ask+reply=Second')
        back(alpha, 'Second')
        [text] = restored(judge)
        for says in (CRITERION, 'The first stage.', project.head()):
            assert says in text, (says, text)
        assert OTHER not in text and 'beta-net' not in text, text


def no_guide():
    with entries(('Judge*', BOTH[0]), ('Alpha', BOTH[1])) as (project, judge, alpha):
        project.git('rm', '-q', '-r', 'NORTE.md', 'docs')
        project.commit()
        ask(alpha, 'Judge', 'alpha-net', 'reply=By the general questions')
        back(alpha, 'By the general questions')
        r = of(judge, 'alpha-net')
        first = texts(r)[0]
        assert 'NORTE.md' in first and 'Where it has none, say so' in first + (r.get('seed') or ''), r


def passed_on(route):
    with entries(('Judge*', route), ('Alpha', BOTH[1])) as (_, judge, alpha):
        judge.say('Hold the second door [fixture:consult=own,about=alpha-net,hand_over,reply=Passed on]')
        [answer] = wait('its answer', lambda: [
            o for o in judge.observe()['originals'] if o['author']['kind'] == 'conversation'
            and o['conversation'] == judge.key], 60)
        rest(judge)
        [prompt] = texts(of(judge, 'alpha-net'))
        assert 'Hold the second door' in prompt and CRITERION in prompt, prompt
        assert 'Project alpha-net, guide at revision' in answer['text'], answer
        assert CRITERION not in '\n'.join(texts(native(judge, main(judge))))
        ask(alpha, 'Judge', None, 'reply=In general')
        text = back(alpha, 'In general')
        assert 'No project was named' in text and set(views(judge)) == {'alpha-net'}, text


def crowded():
    with entries(('Judge*', BOTH[1]), ('Alpha', BOTH[1]), ('Gamma', BOTH[1]),
                 project_conversations=1) as (_, judge, alpha, gamma):
        ask(alpha, 'Judge', 'alpha-net', 'slow=4000+reply=One')
        wait('the first', lambda: live(judge), 40)
        ask(gamma, 'Judge', 'beta-net', 'reply=Two')
        waits = wait('why the second waits', lambda: (views(judge).get('beta-net') or {}).get('waits_for'), 20)
        assert '1 turns of this being run already' in waits and len(live(judge)) == 1, waits
        back(alpha, 'One')
        back(gamma, 'Two')


def at_rest(route):
    with entries(('Judge*', route), ('Alpha', BOTH[1]), project_rest_ms=1500) as (_, judge, alpha):
        ask(alpha, 'Judge', 'alpha-net', 'reply=First')
        back(alpha, 'First')
        session = of(judge, 'alpha-net')['id']
        assert health(judge)['resident'] == 1, health(judge)
        wait('the end of its harness', lambda: health(judge)['resident'] == 0, 20)
        assert main(judge)['serving'], 'the main conversation has no such end'
        ask(alpha, 'Judge', 'alpha-net', 'reply=Second')
        back(alpha, 'Second')
        r = of(judge, 'alpha-net')
        assert r['id'] == session and len(texts(r)) == 2, r


def gone(route):
    with entries(('Judge*', route), ('Alpha', BOTH[1])) as (_, judge, alpha):
        judge.say('Hello [fixture:reply=I am here]')  # so there is a person to tell
        wait('its answer', lambda: 'I am here' in given(judge), 40)
        for name in ('First', 'Second'):
            ask(alpha, 'Judge', 'alpha-net', f'reply={name}')
            back(alpha, name)
        before = views(judge)['alpha-net']
        stop(judge)
        # What is the harness's, and nothing of the adapter's own.
        for path in [p for p in judge.root.rglob(f"*{before['native_session']}.json*") if not p.name.startswith(('adapter', 'mcp'))]:
            path.unlink()
        judge.start()
        ask(alpha, 'Judge', 'alpha-net', 'reply=Third')
        back(alpha, 'Third')
        now = views(judge)['alpha-net']
        assert now['session'] != before['session'] and now['sessions'] == 2, now
        r = of(judge, 'alpha-net')
        seen = '\n'.join([r.get('seed') or '', *texts(r)])
        assert 'The session of this conversation before now is gone' in seen and CRITERION in seen, seen
        assert 'read with the `history` tool' in seen, seen
        [told] = [t for t in given(judge, 'notice') if 'The history of this conversation is gone' in t]
        assert 'alpha-net' in told, told
        # The next one is in the same.
        ask(alpha, 'Judge', 'alpha-net', 'reply=Fourth')
        back(alpha, 'Fourth')
        # The core kept what the harness lost, and only this conversation's.
        ask(alpha, 'Judge', 'alpha-net', 'reply=One+history=Second')
        read = back(alpha, 'One')
        assert f"session {before['session']}, turn " in read and '\n    Second' in read, read
        ask(alpha, 'Judge', 'alpha-net', 'reply=Two+history=I am here')
        read = back(alpha, 'Two')
        assert 'history said' in read and main(judge)['session'] not in read and 'Hello' not in read, read
        assert views(judge)['alpha-net']['session'] == now['session']


def configured(route):
    with entries(('Beta', route), ('Alpha', BOTH[1])) as (_, beta, alpha):
        beta.say('Work [fixture:slow=9000,reply=done with it]')
        wait('its turn', lambda: live(beta) and texts(native(beta, main(beta))), 40)
        first = main(beta)['native_session']
        stop(beta)
        path = beta.root / 'projects.json'
        given_it = json.dumps({**json.loads(path.read_text()), 'project': 'beta-net'})
        path.write_text(given_it)
        beta.start()
        held = health(beta)['conversation']
        assert 'project' not in held and held['wanted'] == 'beta-net' and held['open'], held
        # The project has its own conversation meanwhile, and holds it too.
        ask(alpha, 'Beta', 'beta-net', 'report=done:closed+reply=Of the second')
        back(alpha, 'Of the second')
        wait('the answer', lambda: 'done with it' in given(beta), 60)
        wait('the change', lambda: health(beta)['conversation'] == {'project': 'beta-net'}, 40)
        told = '\n'.join(given(beta, 'notice'))
        assert 'Open: ' in told and 'its project is beta-net now' in told, told
        beta.say('And now [fixture:reply=with the second]')
        wait('its answer', lambda: 'with the second' in given(beta), 60)
        r = native(beta, main(beta))
        assert r['id'] != first and OTHER in '\n'.join(texts(r)), r
        rest(beta)
        stop(beta)
        for wrong, why in ((given_it.replace('beta-net', 'alpha-net'), 'is for project beta-net'), ('{}', 'give it none'), (None, 'give it none'), ('{', 'projects.json: ')):
            path.unlink(missing_ok=True)
            if wrong is not None:
                path.write_text(wrong)
            done = subprocess.run([str(BIN / 'daimon-entry'), str(beta.root / 'entry.json')], capture_output=True, text=True, timeout=60)
            assert done.returncode == 1 and why in done.stderr, (wrong, done)
        path.write_text(given_it)
        beta.start()
        assert health(beta)['conversation'] == {'project': 'beta-net'} and main(beta)['native_session'] == r['id']


def closed(route):
    with entries(('Judge*', route), ('Alpha', BOTH[1])) as (_, judge, alpha):
        ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=First')
        back(alpha, 'First')
        session = of(judge, 'alpha-net')['id']
        ask(alpha, 'Judge', 'alpha-net', 'slow=600000+reply=Second')
        wait('the ruling', lambda: live(judge) == {f'{judge.key}#alpha-net'}, 40)
        assert f'{judge.key}#alpha-net' in holds(judge)
        # It gives whoever has the place of the entry a minute to let go, and is then refused.
        running = subprocess.run([str(BIN / 'daimon-entry'), 'close-projects', str(judge.root / 'entry.json'), '--reason', 'x'], capture_output=True, text=True, timeout=120)
        assert running.returncode == 1 and 'stop its entry first' in running.stderr, running
        stop(judge)
        # A pause of everything besides (#1831), which a release that says 2 reads. No end by itself is said: the project's work has none.
        # In a store that only this question reads: the other topic goes on.
        config = judge.root / 'entry.json'
        kept, apart = config.read_text(), judge.root / 'paused.db'
        now = int(time.time() * 1000)
        with contextlib.closing(sqlite3.connect(judge.flag_path, timeout=30)) as db, contextlib.closing(sqlite3.connect(apart)) as to:
            db.backup(to)
            to.execute("INSERT INTO pauses(id, person, at, number, until, since) VALUES('here', '100', ?, 0, ?, ?)", (now, now + 600_000, now))
            to.commit()
        assert str(judge.flag_path) in kept
        config.write_text(kept.replace(str(judge.flag_path), str(apart)))
        both = asked_back(judge, 1)
        assert [b.split()[0] for b in both['blockers']] == ['everything', 'conversation'] and 'until' not in both and len(check(judge, 2)) == 1, both
        config.write_text(kept)
        assert list(close(judge, 'it does not end')) == [f'{judge.key}#alpha-net']
        assert check(judge, 1) == [] and close(judge, 'again') == {}
        [told] = wait('who asked is told', lambda: returns(alpha, 'Closed before its end') or [
            o['text'] for o in alpha.observe()['originals'] if 'Closed before its end' in o['text']], 60)
        assert 'it does not end' in told and 'reply=First' not in told, told
        judge.start()
        ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=Third')
        back(alpha, 'Third')
        assert of(judge, 'alpha-net')['id'] == session
        time.sleep(3)
        assert len([o for o in alpha.observe()['originals'] if 'it does not end' in o['text']]) == 1 and not returns(alpha, 'Second')
        # What an earlier release needs is written with the entry down only, whole or not at all, and once.
        said = asked_back(judge, 1)
        assert not said['ok'] and 'stop its entry first' in said['error'] and not left(judge), said
        stop(judge)
        with takes_nothing_for_an_earlier_one(judge.root / 'entry'):
            said = asked_back(judge, 1)
            assert not said['ok'] and said['error'] and not left(judge), said
        assert check(judge, 1) == [] and (there := left(judge)) and check(judge, 1) == [] and left(judge) == there, there
        judge.start()
        ask(alpha, 'Judge', 'alpha-net', 'report=done:closed+reply=Fourth')
        back(alpha, 'Fourth')
        assert not left(judge) and of(judge, 'alpha-net')['id'] == session


def moved(route):
    """`cd` moves the main conversation; the project's goes after it, with its
    history, whether its harness is up or not."""
    with entries(('Judge*', route), ('Alpha', BOTH[1])) as (_, judge, alpha):
        ask(alpha, 'Judge', 'alpha-net', 'reply=First')
        back(alpha, 'First')
        rest(judge)
        session = of(judge, 'alpha-net')['id']
        for name, up in (('Second', True), ('Third', False)):
            there = judge.root / f'there-{name}'
            there.mkdir()
            if not up:
                judge.restart()
                assert health(judge)['resident'] == 0, health(judge)
            done = subprocess.run([str(BIN / 'daimon-entry'), 'cd', str(judge.root / 'entry.json'), str(there)],
                                  capture_output=True, text=True, timeout=300)
            assert done.returncode == 0, done
            assert main(judge)['workspace'] == str(there)
            ask(alpha, 'Judge', 'alpha-net', f'reply={name}')
            back(alpha, name)
            r = of(judge, 'alpha-net')
            assert r['id'] == session and 'reply=First' in '\n'.join(texts(r)), r
            assert r['workspace'] == str(there), r
            rest(judge)


def moved_on_each():
    for route in BOTH:
        moved(route)


def followed(route):
    """The main conversation moved and the project's harness does not confirm
    that it follows: no ruling is made in the old directory, and it follows
    once it can."""
    with entries(('Judge*', route), ('Alpha', BOTH[1])) as (_, judge, alpha):
        ask(alpha, 'Judge', 'alpha-net', 'reply=First')
        back(alpha, 'First')
        rest(judge)
        session, there = of(judge, 'alpha-net')['id'], judge.root / 'there'
        there.mkdir()
        done = subprocess.run([str(BIN / 'daimon-entry'), 'cd', str(judge.root / 'entry.json'), str(there)],
                              capture_output=True, text=True, timeout=300)
        assert done.returncode == 0, done
        (there / '.silent').touch()
        ask(alpha, 'Judge', 'alpha-net', 'reply=Second')
        wait('the move given up', lambda: views(judge)['alpha-net']['failed_opens'], 200)
        assert not returns(alpha, 'Second') and 'reply=Second' not in '\n'.join(texts(of(judge, 'alpha-net')))
        (there / '.silent').unlink()
        wait('the answer', lambda: returns(alpha, 'Second'), 200)
        r = of(judge, 'alpha-net')
        assert r['id'] == session and r['workspace'] == str(there) and 'reply=First' in '\n'.join(texts(r)), r


def followed_on_each():
    for route in BOTH:
        followed(route)


def with_a_command():
    with entries(('Judge*', 'codex'), ('Alpha', BOTH[1])) as (_, judge, alpha):
        ask(alpha, 'Judge', 'alpha-net', 'background=30000+wake=turn+wake_text=Built+reply=First')
        back(alpha, 'First')
        rest(judge)
        session, there = of(judge, 'alpha-net')['id'], judge.root / 'there'
        there.mkdir()
        done = subprocess.run([str(BIN / 'daimon-entry'), 'cd', str(judge.root / 'entry.json'), str(there)],
                              capture_output=True, text=True, timeout=300)
        assert done.returncode == 0, done
        ask(alpha, 'Judge', 'alpha-net', 'reply=Second')
        wait('what it waits for', lambda: 'sleep 600' in (views(judge)['alpha-net'].get('waits_for') or ''))
        own = lambda: ' '.join(p.read_text() for p in judge.root.rglob('own-turns'))  # noqa: E731
        assert not own() and not returns(alpha, 'Second'), 'the command ended too early: this shows nothing'
        wait('what the command brings', lambda: 'said' in own(), 60)
        wait('the answer', lambda: returns(alpha, 'Second'), 90)
        r = of(judge, 'alpha-net')
        assert r['id'] == session and r['workspace'] == str(there) and 'reply=First' in '\n'.join(texts(r)), r


def stopped_on_each():
    for route in BOTH:
        stopped(route)


def restarted_on_each():
    for route in BOTH:
        restarted(route)


def compacted_on_each():
    for route in BOTH:
        compacted(route)


def passed_on_each():
    for route in BOTH:
        passed_on(route)


def at_rest_on_each():
    for route in BOTH:
        at_rest(route)


def gone_on_each():
    for route in BOTH:
        gone(route)


def configured_on_each():
    for route in BOTH:
        configured(route)


def closed_on_each():
    for route in BOTH:
        closed(route)


if __name__ == '__main__':
    run([('C1 two projects at once in two arbiters, without mixing', at_once),
         ('C2 a Stop reaches the conversations of the projects', stopped_on_each),
         ('C3 a restart in the middle of a ruling', restarted_on_each),
         ('C4 a compaction in the middle of a ruling', compacted_on_each),
         ('C5 a project with no guide of its own', no_guide),
         ("C6 a person's words go to the project's own conversation", passed_on_each),
         ('C7 more requests than turns at once', crowded),
         ("C8 a project's harness at rest ends and comes back", at_rest_on_each),
         ('C9 a history that is gone is begun again once and told', gone_on_each),
         ('C10 a first project waits for what is open, and is for good', configured_on_each),
         ('C11 a person closes what holds the way back, and who asked reads why', closed_on_each),
         ("C12 the main conversation moves and the projects' go after it", moved_on_each),
         ("C13 a project's that does not follow serves nothing from the old directory", followed_on_each),
         ("C14 a command that only the adapter knows of holds a project's move", with_a_command)])
