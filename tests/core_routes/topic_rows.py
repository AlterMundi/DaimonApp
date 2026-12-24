#!/usr/bin/env python3
"""What a topic that moves uses, through the production entry with the adapter
of its harness (docs/ecosystem-capability-catalog.md, "The gate of a move"),
the native fixtures and a fake Bot API. No account and no network.

G. the person's /goal: set, shown, paused, resumed and cleared. The core
   continues a goal only while it is active.
L. a harness with no native goal, and so no stop hook that asks: the core
   gives the goal one turn after each completed one, until the loop brake
   holds it (told once), a person writes again, or the session ends the goal.
N. the entry dies during a turn: the harness ends it with nobody there, and
   the next start publishes that answer once. The input is given once.
C. the session itself asks another conversation and sets and ends its own
   goal, with the controller's tools.
M. a topic's sessions have the servers of its list and no other, also after
   a restart and in a new session; one that the old engine gave the topic and
   its list lacks holds the move.
H. each topic gets its own Home grant: one without a grant has no publisher.
P. the account pool's seat is the only way to pay a topic's Claude has, and
   it stays with the session across a restart.
T. a server of the list that does not connect is told: to the model in every
   turn, to the person once and once that it is back. The turns run.
Q. the subagents that a quota cut stopped are named in the next prompt.
V. another version of the harness than the qualified one: one alert to
   operations, both in /status and health, and its end when they match.
S. /status tells the context used, and the models and commands offered.
R. what the session asks held waits for its file, and is sent once with no
   turn of the session's.
B. after a renewal the owner binds the earlier session again, and its harness
   goes on with it.
F. failed turns in a row: the person is told once in the topic, with the
   cause, across a restart, and once that it answers again.

usage: topic_rows.py <daimon-test-entry> <daimon-reference-adapter>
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
import urllib.request

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
from harness import FakeBot, run  # noqa: E402
from j_direct import Node, answers, asked, consultation, returned  # noqa: E402
from j_entry_alerts import alerts_config, failing_turns, published  # noqa: E402
from j_files import BIN, CHAT, Rig, wait  # noqa: E402
from j_switch_harness import control_secret  # noqa: E402
from routes import entry_adapter  # noqa: E402

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[2] / 'scripts'))
import topic_acceptance  # noqa: E402

MCP_SERVER = str(pathlib.Path(__file__).resolve().parents[1] / 'native_fixtures' / 'mcp_server.py')
SERVER = {'command': sys.executable, 'args': [MCP_SERVER]}


ROUTES = [('Claude', 'claude-agent-sdk'), ('Codex', 'codex'), ('Antigravity', 'acp-antigravity'), ('Muse', 'acp-muse')]


def production(entry):
    """What serves the topic is the program a release runs, no test stand-in."""
    assert pathlib.Path(os.readlink(f'/proc/{entry.pid}/exe')).name == 'daimon-entry'


class Topic(Rig):
    def start(self, program=None):
        super().start(program)
        production(self.entry)

    def health(self):
        with urllib.request.urlopen(self.status + '/v1/health', timeout=10) as r:
            return json.load(r)


def topic(route, adapter=None, **config):
    """A topic served by a route's own adapter."""
    def made(root):
        return {**entry_adapter(BIN, route), **(adapter(root) if adapter else {})}
    thread = config.pop('thread', 8)
    return Topic(thread=thread, adapter=made, **config,
               conversation={'id': f'{CHAT}:{thread}', 'name': 'Moved', 'harness': route})


def history(x):
    """Every input the harness's sessions were given."""
    return [h['text'] for p in (x.root / 'entry' / 'adapter').glob('native-*.json')
            for h in json.loads(p.read_text())['history']]


def given(x, needle):
    return sum(needle in text for text in history(x))


def settled(x, needle):
    return any(needle in o['text'] and o['outcome'] == 'settled' for o in x.observe()['originals'])


def goals(route):
    with topic(route, core={'automatic_limit': 99, 'human_goal_limit': 99, 'wait_backoff_ms': 0}) as x:
        def goal(args, told):
            before = len(x.texts(told))
            x.say(f'/goal {args}'.strip(), control={'command': '/goal', 'args': args})
            return wait(f'/goal {args}', lambda: x.texts(told)[before:])[0]

        def turns():
            return sum(t['continuation'] for t in x.observe()['turns'])

        def running():
            return any(t['state'] == 'running' for t in x.observe()['turns'])

        def rests(what):
            wait('the turn at work ends', lambda: not running())
            before = turns()
            time.sleep(2)
            assert turns() == before, f'{what} and it went on'

        def goes_on(what):
            before = turns()
            wait(f'{what}: it goes on', lambda: turns() > before)
        assert 'Polish the draft' in goal('Polish the draft [fixture:slow=300]', 'Goal set')
        goes_on('set')
        assert 'Polish the draft' in goal('', 'Goal: active')
        goal('pause', 'Goal paused')
        rests('paused')
        x.restart()
        rests('paused, after a restart')
        goal('resume', 'Goal resumed')
        goes_on('resumed')
        goal('clear', 'Goal cleared')
        rests('cleared')
        assert not [g for g in x.observe()['goals'] if g['status'] == 'active'], x.observe()['goals']
        goal('', 'No goal is set')
        assert not given(x, '/goal'), 'a command was given to the model'


def goal_loop(route):
    """The goal's own turns there: `Continue working on the goal: OBJECTIVE`,
    whose directives the fixture acts out in each one."""
    limit = 3
    with topic(route, core={'human_goal_limit': limit, 'wait_backoff_ms': 0}) as x:
        def steps(objective):
            return given(x, f'Continue working on the goal: {objective}')

        def at_rest():
            turns = x.observe()['turns']
            assert sum(t['state'] == 'running' for t in turns) <= 1, turns
            return all(t['result'] for t in turns)

        def stays(objective, n):
            wait('at rest', at_rest)
            time.sleep(3)
            assert at_rest() and steps(objective) == n, (steps(objective), n)
        x.say('Hello [fixture:reply=Here]')
        wait('the first answer', lambda: x.texts('Here'))
        x.say('/goal Draft it', control={'command': '/goal', 'args': 'Draft it [fixture:slow=300]'})
        wait('the loop brake', lambda: x.texts('Paused: '), 30)
        stays('Draft it', limit)
        x.restart()
        stays('Draft it', limit)
        x.say('Go on, please [fixture:reply=On it]')
        wait('the answer', lambda: x.texts('On it'))
        wait('it goes on after the message', lambda: steps('Draft it') == 2 * limit, 30)
        stays('Draft it', 2 * limit)
        x.say('/goal Close it', control={'command': '/goal', 'args': 'Close it [fixture:goal_clear]'})
        wait('the session ends its goal', lambda: steps('Close it') and not [
            g for g in x.observe()['goals'] if g['status'] in ('active', 'paused')])
        stays('Close it', 1)
        assert len(x.texts('Paused: ')) == 2, x.texts('Paused: ')


def cut_by_a_crash(route):
    with topic(route) as x:
        x.say('Before [fixture:reply=First]')
        wait('the first answer', lambda: x.texts('First'))
        x.say('Long work [fixture:slow=2500,reply=Finished while nobody was there]')
        wait('the turn at work', lambda: given(x, 'Long work') and any(
            t['state'] == 'running' for t in x.observe()['turns']))
        x.entry.kill()
        x.entry.wait(10)
        time.sleep(5)
        assert not x.texts('Finished while'), 'answered with no entry'
        x.start()
        wait('its answer', lambda: x.texts('Finished while'))
        wait('it is settled', lambda: settled(x, 'Long work'))
        x.say('After [fixture:reply=And it goes on]')
        wait('the next answer', lambda: x.texts('And it goes on'))
        x.restart()
        time.sleep(2)
        counts = given(x, 'Long work'), len(x.texts('Finished while')), len(x.texts('cannot confirm'))
        assert counts == (1, 1, 0), counts


class Asker(Node):
    """A conversation of the new core on a route's own adapter."""

    def __init__(self, route, *where):
        self.route = route
        super().__init__(*where)

    def start(self):
        path = self.root / 'entry.json'
        config = json.loads(path.read_text())
        config['adapter'] = entry_adapter(BIN, self.route)
        config['conversation']['harness'] = self.route
        path.write_text(json.dumps(config))
        super().start()
        production(self.entry)


def controller(route):
    with tempfile.TemporaryDirectory(prefix='core-controller-') as tmp, contextlib.closing(FakeBot()) as bot:
        root, nodes = pathlib.Path(tmp), []
        try:
            nodes.append(Asker(route, root / 'alpha', bot, root / 'flag.sqlite', 8, 'Alpha'))
            nodes.append(Node(root / 'beta', bot, root / 'flag.sqlite', 9, 'Beta'))
            alpha, beta = nodes
            alpha.say('Is the split fair? [fixture:consult=Beta]')
            c = wait('the consultation', lambda: consultation(alpha))
            assert c['to'] == 'Beta', c
            [o] = wait('the request at Beta', lambda: asked(beta))
            assert (o['author']['id'], o['author']['name']) == (alpha.key, 'Alpha'), o
            wait('the return', lambda: returned(alpha), 30)
            assert len(answers(alpha, 'Beta')) == 1, answers(alpha, 'Beta')
            alpha.say('Keep at it [fixture:goal=Finish the plan]')
            goal = wait('its own goal', lambda: next(
                (g for g in alpha.observe()['goals'] if g['objective'] == 'Finish the plan'), None))
            assert goal['conversation'] == alpha.key, goal
            # Said while a continuation runs, it is steered into that one,
            # where the fixture calls no tool: it is said again.
            def ended():
                return not [g for g in alpha.observe()['goals'] if g['status'] in ('active', 'paused')]
            for n in range(20):
                alpha.say(f'It is finished ({n}) [fixture:goal_clear]')
                time.sleep(1)
                if ended():
                    break
            assert ended(), alpha.observe()['goals']
            assert not beta.observe()['goals'], 'the goal of another conversation'
        finally:
            for n in nodes:
                n.close()


def held(route):
    with tempfile.TemporaryDirectory(prefix='core-held-') as tmp, contextlib.closing(FakeBot()) as bot:
        root, nodes = pathlib.Path(tmp), []
        try:
            nodes.append(Asker(route, root / 'alpha', bot, root / 'flag.sqlite', 8, 'Alpha'))
            nodes.append(Node(root / 'beta', bot, root / 'flag.sqlite', 9, 'Beta'))
            alpha, beta = nodes
            mark = root / 'ready'
            alpha.say(f'Ask it later [fixture:consult=Beta,hold_file={mark}]')
            c = wait('the held request', lambda: consultation(alpha))
            wait('at rest', lambda: all(t['result'] for t in alpha.observe()['turns']))
            before = len(alpha.observe()['turns'])
            time.sleep(1)
            assert not asked(beta), 'sent before its time'
            mark.write_text('0\n')
            wait('the request at Beta', lambda: asked(beta), 60)
            wait('the return', lambda: returned(alpha), 30)
            [answer] = answers(alpha, 'Beta')
            by = [t['originals'] for t in alpha.observe()['turns'][before:]]
            assert by in ([], [[answer['id']]]), 'the session ran a turn to send it'
            assert len(asked(beta)) == 1 and consultation(alpha)['id'] == c['id']
        finally:
            for n in nodes:
                n.close()


def bound_again(route):
    with topic(route, control_secret=control_secret) as x:
        def of(word):
            x.say(f'{word} [fixture:reply=Answer {word}]')
            wait(f'the answer to {word}', lambda: x.texts(f'Answer {word}') and settled(x, word))
            wait('at rest', lambda: all(t['result'] for t in x.observe()['turns']))
            [record] = [p.name for p in (x.root / 'entry' / 'adapter').glob('native-*.json')
                        if any(word in h['text'] for h in json.loads(p.read_text())['history'][-1:])]
            return record

        def ask(*args):
            p = subprocess.run([str(BIN / 'daimon-entry'), args[0], str(x.root / 'entry.json'), *args[1:]],
                               capture_output=True, text=True, timeout=60)
            assert p.returncode == 0, p.stderr
        first, session = of('Uno'), x.observe()['conversations'][0]['session']
        ask('renew', '--reason', 'by mistake')
        second = of('Dos')
        assert second != first, 'the same native session'
        ask('bind', '--to', session, '--reason', 'undo it')
        assert of('Tres') == first, 'not the session that was bound'
        x.restart()
        assert of('Cuatro') == first


def listed(root, servers):
    path = root / 'mcp-list.json'
    path.write_text(json.dumps({'servers': servers}))
    path.chmod(0o600)
    return str(path)


def used(x):
    """The servers the harness's session was given and could list."""
    path = x.root / 'entry' / 'adapter' / 'mcp-used.json'
    return json.loads(path.read_text()) if path.exists() else {}


def servers(route):
    chosen = [{'name': 'drive', **SERVER}, {'name': 'notes', **SERVER, 'tools': ['digest']}]
    with topic(route, lambda root: {'mcp_servers': listed(root, chosen)}) as x:
        state = x.root / 'entry' / 'adapter'

        def has_them(when):
            (state / 'mcp-used.json').unlink(missing_ok=True)
            x.say(f'Work {when}')
            wait(f'{when}: the answer', lambda: settled(x, f'Work {when}'))
            got = {name: spec.get('tools') for name, spec in used(x).items() if name != 'daimon'}
            assert got == {'drive': ['digest', 'other'], 'notes': ['digest']}, f'{when}: {got}'
        has_them('at first')
        x.restart()
        has_them('after a restart')
        x.say('/renew', control={'command': '/renew', 'args': ''})
        wait('a new session', lambda: x.texts('Session renewed'))
        has_them('in a new session')
        assert len(list(state.glob('native-*.json'))) == 2, 'the same session'


def moved_servers(route):
    """The servers of a topic in the old engine against its entry's list, as
    the move's report compares them, and against what its session then has."""
    with tempfile.TemporaryDirectory(prefix='core-old-') as tmp:
        old = pathlib.Path(tmp)
        plain = {'command': '/bin/true'}
        (old / 'owner.json').write_text(json.dumps({'sharedDmk': {'x': 1}, 'mcpServers': {'drive': plain}}))
        (old / 'config.toml').write_text(''.join(f'[mcp_servers.{n}]\ncommand="/bin/true"\n' for n in ('drive', 'hmk'))
                                         + '[mcp_servers.off]\ncommand="/bin/true"\nenabled=false\n')
        gateway = old / 'gateway.toml'
        gateway.write_text(f'[codex]\n[interaction.claude_foreground]\nworker_command=["x", "--profile", "{old}/owner.json"]\n')
        with contextlib.closing(sqlite3.connect(':memory:')) as db, codex_home(old):
            db.executescript("""CREATE TABLE sessions(id, chat_id, thread_id); CREATE TABLE new_topic_harness(session_id, harness);
                CREATE TABLE turns(id, session_id, execution_harness); CREATE TABLE interaction_creations(entry_chat, topic, doc);""")
            db.execute('INSERT INTO sessions VALUES(1, ?, 8)', (CHAT,))
            db.execute('INSERT INTO turns VALUES(1, 1, ?)', (topic_acceptance.FAMILIES[route],))
            had = topic_acceptance.old_servers(db, gateway, old / 'none.json', CHAT, 8)
        assert had == {'drive', 'hmk'}, had
        entry = {'conversation': {'harness': route}, 'adapter': {'mcp_servers': listed(old, [{'name': 'drive', **SERVER}])}}

        def judged():
            lost = topic_acceptance.lost(had, topic_acceptance.listed(entry))
            return lost, topic_acceptance.is_set('mcp_servers', entry, None, 0, CHAT, 8, lost)
        assert judged() == (['hmk'], False), judged()
        chosen = [{'name': 'drive', **SERVER}, {'name': 'dmk', **SERVER}]
        listed(old, chosen)
        assert judged() == ([], True), judged()
        with topic(route, lambda root: {'mcp_servers': listed(root, chosen)}) as x:
            x.say('Work here')
            wait('the answer', lambda: settled(x, 'Work here'))
            assert not topic_acceptance.lost(had, used(x)), used(x)


def server_down(route):
    core = {'automatic_limit': 99, 'human_goal_limit': 99, 'wait_backoff_ms': 0}
    with tempfile.TemporaryDirectory(prefix='core-down-') as tmp:
        down = pathlib.Path(tmp) / 'down'
        down.touch()
        chosen = [{'name': 'drive', **SERVER}, {'name': 'notes', **SERVER, 'args': [MCP_SERVER, '--down', str(down)]}]
        with topic(route, lambda root: {'mcp_servers': listed(root, chosen)}, core=core, alerts=alerts_config()) as x:
            x.flag('assign', f'{CHAT}:7', 'old')
            line = 'were not connected when this message was sent: notes.'

            def turn(text):
                x.say(text)
                wait(f'{text}: the answer', lambda: settled(x, text))
                [prompt] = [t for t in history(x) if text in t]
                states = {s['name']: (s['state'], s.get('connected')) for s in x.health()['mcp_servers']['servers']}
                assert states['drive'] == ('configured', True), states
                return prompt.count(line), states['notes']
            assert turn('Work one') == (1, ('configured', False)), history(x)
            [told] = wait('the person is told', lambda: x.texts('which did not connect'), 30)
            assert 'did not connect: notes.' in told, told
            assert turn('Work two') == (1, ('configured', False)), history(x)
            x.restart()
            assert turn('Work three') == (1, ('configured', False)), history(x)
            # A goal's continuations are turns too.
            goal = 'Polish it [fixture:slow=500]'
            x.say(f'/goal {goal}', control={'command': '/goal', 'args': goal})
            wait('two continuations', lambda: given(x, 'Continue working on the goal') > 1)
            went_on = [t for t in history(x) if 'Continue working on the goal' in t]
            assert all(t.count(line) == 1 for t in went_on), went_on
            assert len(x.texts('which did not connect')) == 1, 'told again'
            down.unlink()
            # The same process connects it: with no new session and no restart.
            wait('it is back', lambda: x.texts('Connected again: notes.'), 30)
            x.say('/goal clear', control={'command': '/goal', 'args': 'clear'})
            wait('the goal is over', lambda: x.texts('Goal cleared'))
            assert turn('Work four') == (0, ('configured', True)), history(x)
            time.sleep(6)
            assert (len(x.texts('which did not connect')), len(x.texts('Connected again'))) == (1, 1), 'told again'


def server_slow():
    """One that needs more than a new Claude gets: the turns go without it and
    the process that is connecting it is never replaced."""
    core = {'automatic_limit': 99, 'human_goal_limit': 99, 'wait_backoff_ms': 0}
    slow = {'name': 'notes', **SERVER, 'args': [MCP_SERVER, '--slow', '26']}
    with topic('claude-agent-sdk', lambda root: {'mcp_servers': listed(root, [slow])}, core=core, alerts=alerts_config()) as x:
        x.flag('assign', f'{CHAT}:7', 'old')
        line, pids = 'were not connected when this message was sent: notes.', set()

        def went_on():
            got = [line in t for t in history(x) if 'Continue working on the goal' in t]
            if got:
                pids.add((x.root / 'entry' / 'adapter' / 'claude.pid').read_text())
            return got
        goal = 'Polish it [fixture:slow=700]'
        x.say(f'/goal {goal}', control={'command': '/goal', 'args': goal})
        wait('continuations with it', lambda: went_on().count(False) > 2, 60)
        got = went_on()
        assert got[0] and got == sorted(got, reverse=True), got
        assert len(pids) == 1, f'the process was replaced: {pids}'
        wait('the person knows both', lambda: x.texts('Connected again: notes.'), 30)
        assert (len(x.texts('did not connect: notes.')), len(x.texts('Connected again'))) == (1, 1)


def stopped_by_quota():
    with topic('claude-agent-sdk') as x:
        x.say('Work one')
        wait('the answer', lambda: settled(x, 'Work one'))
        [native] = (x.root / 'entry' / 'adapter').glob('native-*.json')
        session = native.stem.removeprefix('native-')
        [transcript] = x.root.glob(f'**/{session}.jsonl')
        agents = transcript.with_suffix('') / 'subagents'
        agents.mkdir(parents=True)
        cut = {'type': 'assistant', 'error': 'rate_limit'}
        for name, rows in (('a1cut2', [{'type': 'assistant'}, cut]), ('b1went3', [cut, {'type': 'assistant'}]), ('c1cut4', [cut])):
            (agents / f'agent-{name}.jsonl').write_text(''.join(json.dumps(r) + '\n' for r in rows))
            time.sleep(0.05)
        x.say('Work two')
        wait('the answer', lambda: settled(x, 'Work two'))
        assert not given(x, 'a1cut2'), 'named with no cut'
        x.say('Work three [fixture:quota_after_work]')
        wait('the notice of the cut', lambda: x.texts('nothing is sent again automatically'))
        x.say('Work four')
        wait('the answer', lambda: settled(x, 'Work four'))
        [prompt] = [t for t in history(x) if 'Work four' in t]
        assert 'stopped at that boundary: c1cut4, a1cut2. Resume' in prompt, prompt


def status(x):
    before = len(x.texts('Status of'))
    x.say('/status', control={'command': '/status', 'args': ''})
    return wait('its status', lambda: x.texts('Status of')[before:])[0].splitlines()


def another_version():
    with topic('claude-agent-sdk', alerts=alerts_config()) as x:
        x.flag('assign', f'{CHAT}:7', 'old')
        state = x.root / 'entry' / 'adapter'
        x.say('Work one')
        wait('the answer', lambda: settled(x, 'Work one'))
        qualified = x.health()['harness']['qualified']
        assert x.health()['harness']['version'] == qualified and not any('Harness version' in line for line in status(x))
        (state / 'claude-version').write_text('9.9.9')
        x.restart()
        x.say('Work two')  # The turn runs.
        wait('the answer', lambda: settled(x, 'Work two'))
        [opened] = wait('the alert', lambda: published(x), 30)
        assert (opened['phase'], opened['processing_state']) == ('harness_version', 'open'), opened
        assert '9.9.9' in opened['summary'] and qualified in opened['summary'] and 'claude_tasks_real.py' in opened['action'], opened
        assert x.health()['harness']['version'] == '9.9.9', x.health()['harness']
        assert f'Harness version: 9.9.9, not the qualified one ({qualified})' in status(x), status(x)
        x.restart()
        x.say('Work three')
        wait('the answer', lambda: settled(x, 'Work three'))
        time.sleep(6)
        assert len(published(x)) == 1, 'an alert for each start'
        # It is no reason not to go back to an earlier entry.
        x.entry.kill()
        x.entry.wait(10)
        p = subprocess.run([str(BIN / 'daimon-entry'), 'rollback-check', str(x.root / 'entry.json')], capture_output=True, text=True, timeout=60)
        assert json.loads(p.stdout) == {'ok': True, 'blockers': []}, p.stdout
        assert 'harness_version' not in (x.root / 'entry' / 'alerts.json').read_text()
        (state / 'claude-version').unlink()
        x.restart()
        x.say('Work four')
        wait('its end', lambda: len(published(x)) == 2, 30)
        assert published(x)[1]['processing_state'] == 'resolved', published(x)
        assert not x.texts('9.9.9') or all('Status of' in t for t in x.texts('9.9.9')), 'the person was told'


def offered():
    with topic('claude-agent-sdk') as x:
        assert 'Context: the harness has told none' in status(x)
        x.say('Work one')
        wait('the answer', lambda: settled(x, 'Work one'))
        lines = status(x)
        for line in ('Context: 1% used (15 of 200000 tokens)', 'Models it offers: default, one, two',
                     "The harness's own commands (2, not run from here): compact, context"):
            assert line in lines, (line, lines)


@contextlib.contextmanager
def codex_home(path):
    was = os.environ.get('CODEX_HOME')
    os.environ['CODEX_HOME'] = str(path)
    try:
        yield
    finally:
        os.environ.pop('CODEX_HOME')
        if was is not None:
            os.environ['CODEX_HOME'] = was


def home_grants():
    with tempfile.TemporaryDirectory(prefix='core-grants-') as tmp:
        grants = pathlib.Path(tmp)
        grant = grants / '8.json'
        grant.write_text(json.dumps({'schema': 'daimon.home-topic-publisher/v1', 'topic': '0' * 24,
                                     'authorization': 'k' * 43, 'expires': int(time.time()) + 600}))
        grant.chmod(0o600)
        home = {'name': 'home', **SERVER, 'custody': {
            'kind': 'home_publisher', 'chat_id': CHAT, 'base': 'https://home.example.org', 'grants': str(grants)}}
        for thread, state in ((8, 'configured'), (9, 'left_out')):
            with topic('codex', lambda root: {'mcp_servers': listed(root, [home])}, thread=thread) as x:
                x.say('Publish it')
                wait('the answer', lambda x=x: settled(x, 'Publish it'))
                report = json.loads((x.root / 'entry' / 'adapter' / 'mcp-servers.json').read_text())['servers']
                assert [(s['name'], s['state']) for s in report] == [('home', state)], report
                assert ('home' in used(x)) == (state == 'configured'), used(x)
                if state == 'configured':
                    line = used(x)['home']['command']
                    assert line[-4:] == ['--base', 'https://home.example.org', '--credential', str(grant)], line


def seat():
    from pool_checks import Pool
    pool = Pool(BIN, 'claude-agent-sdk')
    keys = ['ANTHROPIC_API_KEY=k', 'ANTHROPIC_AUTH_TOKEN=k', 'ANTHROPIC_BASE_URL=http://127.0.0.1:9',
            'CLAUDE_CODE_OAUTH_TOKEN=k', 'CLAUDE_CODE_USE_BEDROCK=1']

    def paid(root):
        args = entry_adapter(BIN, 'claude-agent-sdk')['args']
        more = [a for o in pool.options() for a in ('--option', o)] + [a for k in [f'HOME={pool.root}', *keys] for a in ('--env', k)]
        return {'args': [*args, *more]}
    try:
        with topic('claude-agent-sdk', paid) as x:
            state, slots = x.root / 'entry' / 'adapter', []
            for when in ('at first', 'after a restart'):
                x.say(f'Work {when}')
                wait(f'{when}: the answer', lambda when=when: settled(x, f'Work {when}'))
                env = json.loads((state / 'claude-env.json').read_text())
                slot = json.loads((state / 'seat.json').read_text())['slot']
                assert env['CLAUDE_CONFIG_DIR'] == str(pool.seat(slot)), env['CLAUDE_CONFIG_DIR']
                named = {k.split('=')[0] for k in keys}
                assert not named & set(env), sorted(named & set(env))
                assert [e for (e,) in pool.rows('SELECT email FROM pins')] == [pool.email(slot)], pool.rows('SELECT * FROM pins')
                slots.append(slot)
                x.restart()
            assert slots[0] == slots[1], slots
    finally:
        pool.done()


def told_of_failures():
    with Topic(alerts=alerts_config()) as x:
        x.flag('assign', f'{CHAT}:7', 'old')
        failing_turns(x, 2)
        time.sleep(6)
        assert not x.texts('several times in a row'), 'told before the third'
        x.say('Work 3 [fixture:quota_after_work]')
        [told] = wait('the person is told', lambda: x.texts('several times in a row'), 30)
        assert 'usage limit' in told and 'Your messages are kept' in told and 'once the limit resets' in told, told
        # The notice of the message itself rules on sending it again.
        assert 'send it again' not in told and 'the notice of each' in told, told
        assert x.texts('nothing is sent again automatically'), 'no notice of the message'
        x.restart()
        x.say('Work 4 [fixture:quota_after_work]')
        time.sleep(8)
        assert len(x.texts('several times in a row')) == 1, 'told again'
        x.say('All good now')
        wait('the all-clear', lambda: x.texts('is answering again'), 30)
        x.restart()
        time.sleep(7)
        counts = len(x.texts('several times in a row')), len(x.texts('is answering again')), len({p['incident_id'] for p in published(x)})
        assert counts == (1, 1, 1), counts


if __name__ == '__main__':
    run([('G Claude: /goal sets, shows, pauses, resumes and clears the goal', lambda: goals('claude-agent-sdk')),
         ('G Codex: /goal sets, shows, pauses, resumes and clears the goal', lambda: goals('codex')),
         ('G Antigravity: /goal sets, shows, pauses, resumes and clears the goal', lambda: goals('acp-antigravity')),
         ('G Muse: /goal sets, shows, pauses, resumes and clears the goal', lambda: goals('acp-muse')),
         ('L Antigravity: a goal gets one turn after each completed one, until the brake or its end', lambda: goal_loop('acp-antigravity')),
         ('L Muse: a goal gets one turn after each completed one, until the brake or its end', lambda: goal_loop('acp-muse')),
         ('N Claude: a turn the entry died in is collected once at the next start', lambda: cut_by_a_crash('claude-agent-sdk')),
         ('N Codex: a turn the entry died in is collected once at the next start', lambda: cut_by_a_crash('codex')),
         ('N Antigravity: a turn the entry died in is collected once at the next start', lambda: cut_by_a_crash('acp-antigravity')),
         ('N Muse: a turn the entry died in is collected once at the next start', lambda: cut_by_a_crash('acp-muse')),
         ('C Claude: its session asks another conversation and rules its own goal', lambda: controller('claude-agent-sdk')),
         ('C Codex: its session asks another conversation and rules its own goal', lambda: controller('codex')),
         ('C Antigravity: its session asks another conversation and rules its own goal', lambda: controller('acp-antigravity')),
         ('C Muse: its session asks another conversation and rules its own goal', lambda: controller('acp-muse')),
         ('M Claude: every session of the topic has the servers of its list', lambda: servers('claude-agent-sdk')),
         ('M Codex: every session of the topic has the servers of its list', lambda: servers('codex')),
         ('M Claude: a server the old engine gave and the entry lacks holds the move', lambda: moved_servers('claude-agent-sdk')),
         ('M Codex: a server the old engine gave and the entry lacks holds the move', lambda: moved_servers('codex')),
         ('H Codex: a topic gets its own Home grant, another gets none', home_grants),
         ("P Claude: the pool's seat is the only way to pay, across a restart", seat),
         ('T Claude: a server that does not connect is told to the model each turn and once to the person', lambda: server_down('claude-agent-sdk')),
         ('T Claude: a server slower than a new Claude waits is had by the same process', server_slow),
         ('Q Claude: the subagents a quota cut stopped are named in the next prompt', stopped_by_quota),
         ('V Claude: another version than the qualified one is one alert, and shows in /status and health', another_version),
         ('S Claude: /status tells the context used, the models and the commands', offered),
         *((f'R {name}: a held request waits for its file and is sent once', lambda r=r: held(r)) for name, r in ROUTES),
         *((f'B {name}: the owner binds the earlier session again', lambda r=r: bound_again(r)) for name, r in ROUTES),
         ('F a failure streak is told once to the person, and its end', told_of_failures)])
