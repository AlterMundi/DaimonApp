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
   the next start publishes that answer once. The harness goes on and writes
   it in its own store with the entry dead, and is given nothing again.
   What that turn left in the background is lost with its worker: the person
   and the session are told, once.
K. the entry and its harness die together in a turn: the message is not given
   again, the person is told which work is unfinished and that they can ask to
   go on, and their goal goes on by itself in a new turn that says what was
   cut. The same when the cut turn was a step of the goal; two cuts in a row
   with no step finished stop it, told once, until the person writes.
C. the session itself asks another conversation and sets and ends its own
   goal, with the controller's tools.
M. a topic's sessions have the servers of its list and no other, also after
   a restart and in a new session; one that the old engine gave the topic and
   its list lacks holds the move.
X. a topic whose list has the tribe's mail reads its inbox and answers, only
   with the grant of the body the list names; without it its turns go on.
H. each topic gets its own Home grant: one without a grant has no publisher.
P. the account pool's seat is the only way to pay a topic's Claude has, and
   it stays with the session across a restart; also while the pool serves an
   owner's component, a body of another machine, and renews an idle login.
   And the topic of such a body, whose Claude goes out through the seat proxy:
   which of its turns count as a person's, no quota, a broken socket and a
   proxy that is started again. And with a router at that socket, what
   /status and health say pays: what it named for the last message, or that
   it is unknown. Health says it of a router only.
T. a server of the list that does not connect is told to the model in every
   turn, and shown in /status and health. The person is sent nothing by
   itself. The turns run.
Q. the subagents that a quota cut stopped are named in the next prompt.
V. another version of the harness than the qualified one: one alert to
   operations, both in /status and health, and its end when they match.
S. /status tells the context used, and the models and commands offered.
R. what the session asks held waits for its file, and is sent once with no
   turn of the session's.
B. after a renewal the owner binds the earlier session again, and its harness
   goes on with it.
A. a conversation that changed harness finds, with its own tool, what the
   person said in the session before, with who said it, when and where, also
   after a restart; and it says from when its record is, where the
   conversation came from the old engine. What a move brought as private is
   found in that person's own chat and not in a group.
W. the worker of each harness gives it what the old engine's worker gave it:
   the owner's standing identity, MCP servers (memory among them) and shared
   skills and no others, the model and effort chosen, a picture as a picture,
   the original once; one worker serves the turns of the session. Claude is
   sent no picture here (K65 does); every option that the old engine's own
   `runClaudeTurn` gives it is compared, and one not named fails.
O. a question is answered once; then the entry dies during a turn, and that
   answer is collected once, with nothing given again. The five routes, as
   `real_turn.py` runs them by hand with a real harness.
E. what a message replies to is told also where it carries a file, or where
   it quotes a file or part of a text.
Z. the person pauses everything (`/stop all`) while a turn works: it is cut,
   what the person writes meanwhile is answered, nothing else begins, and at
   the end that turn's message is given again once and answered once.
   `stop_all_real.py` runs it by hand with a real harness.
F. failed turns in a row: the person is told once in the topic, with the
   cause, across a restart, and once that it answers again.
U. one person writes in the app and in Telegram by turns, while no turn runs,
   while one opens, runs or ends: the harness gets every message once, and each
   is answered where it was written; what is written in the app, and its
   answer, is in Telegram too, once. What is written where the turn at work
   answers joins it at once and in order, also past an earlier one for the
   other place, which shows meanwhile that it waits; the rest goes in the order
   received, and is told what came after it and was given before. Antigravity
   (ACP) takes nothing into a turn: there all goes in the order received.
I. with a message for the other place waiting, /stop and a stop in words reach
   the turn at work at once, from Telegram and from the app; the one that
   waited runs once afterwards (after a Stop, once resumed).
J. a correction is offered to a turn that fails before the harness reads it.
   Proven not read (Codex refuses it, Antigravity was never given it), it runs
   once afterwards. Where nobody can say, because the harness died with it, or
   a Claude out of quota took it and refused it too, it is uncertain: told
   once, never given again by itself; where the message before it is, that one
   quotes it as not known to be read. Nothing ever says it was attended. That
   the Antigravity SDK refuses it as Claude does is assumed, not seen.

usage: topic_rows.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry, daimon-engine-flag and the adapters are taken from beside them)
"""
import contextlib
import importlib.util
import json
import os
import pathlib
import re
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import own_processes  # noqa: E402
from harness import FakeBot, run  # noqa: E402
from j_direct import Node, answers, asked, consultation, returned  # noqa: E402
from j_entry_alerts import alerts_config, failing_turns, published  # noqa: E402
import j_files  # noqa: E402
from j_files import BIN, CHAT, Rig, wait  # noqa: E402
from j_files_in import In  # noqa: E402
from j_reactions import shown  # noqa: E402
from j_switch_harness import control_secret  # noqa: E402
from routes import entry_adapter  # noqa: E402

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[2] / 'scripts'))
import topic_acceptance  # noqa: E402

MCP_SERVER = str(pathlib.Path(__file__).resolve().parents[1] / 'native_fixtures' / 'mcp_server.py')
SERVER = {'command': sys.executable, 'args': [MCP_SERVER]}


ROUTES = [('Claude', 'claude-agent-sdk'), ('Codex', 'codex'), ('Antigravity', 'acp-antigravity'), ('Muse', 'acp-muse')]


CLAUDES = [('Claude', 'claude-agent-sdk'), ("Claude's own stream", 'claude-sdk')]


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


def topic(route, adapter=None, rig=None, **config):
    """A topic served by a route's own adapter; `rig`: with more than Topic has."""
    def made(root):
        return {**entry_adapter(BIN, route), **(adapter(root) if adapter else {})}
    thread = config.pop('thread', 8)
    config.update(thread=thread, adapter=made, conversation={'id': f'{CHAT}:{thread}', 'name': 'Moved', 'harness': route})
    return rig(**config) if rig else Topic(**config)


def history(x):
    """Every input the harness's sessions were given."""
    return [h['text'] for p in (x.root / 'entry' / 'adapter').glob('native-*.json')
            for h in json.loads(p.read_text())['history']]


def given(x, needle):
    return sum(needle in text for text in history(x))


def settled(x, needle):
    return any(needle in o['text'] and o['outcome'] == 'settled' for o in x.observe()['originals'])


def words(x, word):
    """Messages that are that answer, alone."""
    return [t for t in x.texts(word) if t.strip().strip('.*`') == word]


def fixture_words(text, how):
    return f'{text} [fixture:{how}]'


def asked_and_cut(x, ask=fixture_words, note=lambda what, seen=True: None, pause=2, gone=6):
    """A question is answered once; then the entry is killed while a turn
    works, and its answer is collected once at the next start, with nothing
    given to the harness again. `real_turn.py` runs this with a real harness."""
    x.say(ask('Answer with this one word and nothing else: BRIDGE', 'reply=BRIDGE'))
    wait('the first answer', lambda: settled(x, 'BRIDGE') and words(x, 'BRIDGE'))
    note('the question is answered')
    assert len(words(x, 'BRIDGE')) == 1, f'{len(words(x, "BRIDGE"))} answers'
    x.say(ask('Run `sleep 20` in the shell, in the foreground, and wait for its end. Then answer with this one word and '
              'nothing else: LANTERN', 'slow=5000,reply=LANTERN'))
    wait('the turn at work', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
    time.sleep(pause)
    note('the turn is at work; the entry is killed now')
    x.entry.kill()
    x.entry.wait(10)
    assert not words(x, 'LANTERN'), 'it answered before it was cut: this shows nothing'
    time.sleep(gone)
    assert not words(x, 'LANTERN'), 'answered with no entry'
    note('nothing was sent with no entry; it is started again now', seen=False)
    x.start()
    wait('its answer', lambda: words(x, 'LANTERN') and settled(x, 'LANTERN'))
    note('the answer of the cut turn is collected')
    x.restart()
    time.sleep(3)
    note('after one more restart')
    [original] = [o for o in x.observe()['originals'] if 'LANTERN' in o['text']]
    assert len(words(x, 'LANTERN')) == 1 and not x.texts('cannot confirm'), 'not once'
    assert len(original['attempts']) == 1, f'given to the harness {len(original["attempts"])} times'


def answered_once(route):
    with topic(route) as x:
        asked_and_cut(x)


def paused_meanwhile(x, ask=fixture_words, note=lambda what, seen=True: None, window=12, pause=2, behind=0, writes=True):
    """The person pauses everything during a turn and writes in that topic.
    `stop_all_real.py` runs this with a real harness. The row is written here,
    in the store of this installation, as the Gateway writes it: of the second
    that Telegram gives. `behind`:
    a command of so many seconds is left in the background before, to end in
    the window; it writes one line a second, so its life is seen from outside.
    Not `writes`: the person says nothing in the window."""
    ticks = x.root / 'ticks'

    def ticked():
        lines = ticks.read_text().split() if ticks.exists() else []
        return f'{len(lines)} of {behind}, the last {time.time() - float(lines[-1]):.0f} s ago' if lines else 'none'

    def stands():
        with contextlib.closing(sqlite3.connect(x.root / 'flag.sqlite', timeout=10)) as db:
            return (db.execute('SELECT state FROM pause_receipts').fetchone() or [None])[0]

    def says():
        with contextlib.closing(sqlite3.connect(x.root / 'flag.sqlite', timeout=10)) as db:
            state, names = db.execute('SELECT state, detail FROM pause_receipts').fetchone() or (None, '')
        return f'{state}, in the background: {names or "nothing"}'
    x.say(ask('Answer with this one word and nothing else: BRIDGE', 'reply=BRIDGE'))
    wait('the first answer', lambda: settled(x, 'BRIDGE') and words(x, 'BRIDGE'))
    if behind:
        x.say(ask(f'Start this in the shell and leave it running in the background, by the means your harness has for that and not with `&` or nohup: `for i in $(seq {behind}); do date +%s >> {ticks}; sleep 1; done`. '
                  'Answer at once with this one word and nothing else: READY', f'background={behind * 1000},reply=READY'))
        wait('it is left in the background', lambda: words(x, 'READY') and settled(x, 'READY'))
    x.say(ask('Run `sleep 20` in the shell, in the foreground, and wait for its end. Then answer with this one word and '
              'nothing else: LANTERN', 'slow=6000,reply=LANTERN'))
    wait('the turn at work', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
    time.sleep(pause)
    note('the turn is at work; everything is paused now')
    now = int(time.time() * 1000)
    until = now + window * 1000
    with contextlib.closing(sqlite3.connect(x.root / 'flag.sqlite', timeout=10)) as db, db:
        db.execute("INSERT INTO pauses(id, person, at, number, until, since) VALUES('trial', '100', ?, 0, ?, ?)", (now // 1000 * 1000, until, now))
    wait('it stopped', lambda: stands() in ('stopped', 'mute'), window)
    note(f'its entry says {says()}; lines of the background: {ticked()}')
    if writes:
        x.say(ask('Answer with this one word and nothing else: MEADOW', 'reply=MEADOW'), date=int(time.time()))
        wait('the person is answered', lambda: words(x, 'MEADOW'), window)
        assert time.time() * 1000 < until, 'the answer came after the end: this shows nothing'
        note('the person was answered')
    turns = len(x.observe()['turns'])
    while time.time() * 1000 < until - 500:
        now = len(x.observe()['turns'])
        # The end of the background may wake the harness: that is noted, not refused.
        assert not words(x, 'LANTERN') and (now == turns or behind), 'something began by itself'
        if now != turns:
            turns = now
            note(f'a turn began in the window; its entry says {says()}; lines of the background: {ticked()}')
        time.sleep(0.3)
    note(f'the window ends; its entry says {says()}; lines of the background: {ticked()}')
    wait('its answer', lambda: words(x, 'LANTERN') and settled(x, 'LANTERN'))
    time.sleep(3)
    note('the turn that was cut is done')
    [original] = [o for o in x.observe()['originals'] if 'LANTERN' in o['text']]
    assert (len(words(x, 'LANTERN')), len(original['attempts'])) == (1, 2), original


def paused(route):
    with topic(route) as x:
        paused_meanwhile(x)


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


def goal_reported(route):
    """The person's goal, then the session's own: what `goal_get` tells the
    session and what `/v1/observe` tells the owner are the same goal, which on
    Codex is also the one of its native thread; the topic is told who set it."""
    with topic(route, core={'automatic_limit': 0, 'human_goal_limit': 1, 'wait_backoff_ms': 0}) as x:
        def reported(objective, revision, by):
            ask = f'What is it at {revision}?'
            x.say(f'{ask} [fixture:goal_read]')
            [said] = wait('what the session read', lambda: x.texts(ask))
            read = json.JSONDecoder().raw_decode(said.split('goal read ')[1])[0]['goal']
            [goal] = x.observe()['goals']
            assert (goal['objective'], goal['revision'], goal['updated_by']['kind']) == (objective, revision, by), goal
            assert (read['objective'], read['revision'], read['status']) == (objective, revision, goal['status']), (read, goal)
            if route == 'codex':
                def native():
                    threads = (x.root / 'entry' / 'adapter' / 'codex-threads').glob('*.json')
                    return [t['goal']['objective'] for t in (json.loads(p.read_text()) for p in threads) if t.get('goal')]
                wait('the native goal', lambda: native() == [objective])
        x.say('/goal Paint the hull', control={'command': '/goal', 'args': 'Paint the hull'})
        wait('the goal', lambda: x.texts('Goal set'))
        reported('Paint the hull', 1, 'human')
        x.say('Set your own [fixture:goal=Row home]')
        wait('who set it', lambda: x.texts('The session set the goal (revision 2). Objective: Row home'))
        x.restart()
        reported('Row home', 2, 'conversation')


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


def of_the_harness(x):
    """What runs for the entry and its harness: all of this topic but its relay."""
    return [p for p in own_processes.find(x.root) if p not in (x.procs[0].pid, x.entry.pid)]


def at_work(x, needle):
    wait('the turn at work', lambda: given(x, needle) and any(t['state'] == 'running' for t in x.observe()['turns']))


def written(x, answer):
    """The harness's own files (its session store, not the adapter's) that have
    the answer, and not only the message that asks for it."""
    found = []
    for p in (x.root / 'entry' / 'adapter').glob('*/**/*'):
        try:
            if p.is_file() and re.search(f'(?<!reply=){answer}', p.read_text(errors='replace')):
                found.append(p)
        except FileNotFoundError:
            pass  # The harness renamed it between the listing and the read.
    return found


def cut_by_a_crash(route):
    with topic(route) as x:
        x.say('Before [fixture:reply=First]')
        wait('the first answer', lambda: x.texts('First'))
        x.say('Long work [fixture:slow=5000,reply=Finished while nobody was there]')
        at_work(x, 'Long work')
        x.entry.kill()
        x.entry.wait(10)
        assert not written(x, 'Finished while nobody was there'), 'it ended before the entry died: this shows nothing'
        time.sleep(1)
        assert of_the_harness(x), 'nothing goes on with the entry dead'
        wait('its output, with the entry dead', lambda: written(x, 'Finished while nobody was there'), 30)
        time.sleep(1)
        assert not x.texts('Finished while'), 'answered with no entry'
        x.start()
        wait('its answer', lambda: x.texts('Finished while'))
        wait('it is settled', lambda: settled(x, 'Long work'))
        x.say('After [fixture:reply=And it goes on]')
        wait('the next answer', lambda: x.texts('And it goes on'))
        x.restart()
        time.sleep(2)
        [original] = [o for o in x.observe()['originals'] if 'Long work' in o['text']]
        counts = given(x, 'Long work'), len(original['attempts']), len(history(x)), len(x.texts('Finished while')), len(x.texts('cannot confirm'))
        assert counts == (1, 1, 3, 1, 0), counts


def cut_behind_a_dead_entry(route, behind, before=''):
    """What a turn leaves in the background with the entry dead is lost with its
    worker: no core heard of it."""
    with topic(route) as x:
        x.say(f'Before [fixture:{before}reply=First]')
        wait('the first answer', lambda: x.texts('First'))
        x.say(f'Long work [fixture:slow=3000,{behind},reply=It runs behind]')
        at_work(x, 'Long work')
        x.entry.kill()
        x.entry.wait(10)
        wait('its output, with the entry dead', lambda: written(x, 'It runs behind'), 30)
        wait('its worker leaves', lambda: not own_processes.find(x.root, 'daimon-.*'), 30)
        x.start()
        wait('its answer', lambda: x.texts('It runs behind'))
        [told] = wait('the person is told', lambda: x.texts('Left running when'))
        wait('the session is told', lambda: given(x, 'lost: the process that ran it ended') and all(t['result'] for t in x.observe()['turns']))
        x.restart()
        x.say('After [fixture:reply=And it goes on]')
        wait('the next answer', lambda: x.texts('And it goes on'))
        time.sleep(2)
        told_it = ''.join(history(x)).count('lost: the process that ran it ended')
        counts = given(x, 'Long work'), told_it, len(x.texts('Left running when')), len(x.texts('It runs behind'))
        assert counts == (1, 1, 1, 1), (counts, told)


def both_die(x):
    """The entry and all it and its harness run; then the entry starts again."""
    x.entry.kill()
    x.entry.wait(10)
    while left := of_the_harness(x):
        for pid in left:
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)
        time.sleep(0.1)
    x.start()


def steps_of(x, objective):
    """The goal's own turns: each one's input, in order."""
    return [text for text in history(x) if f'goal: {objective}' in text]


def cut_with_its_harness(route):
    """The entry and its harness die together, as no release does it."""
    with topic(route, core={'human_goal_limit': 2, 'wait_backoff_ms': 0}) as x:
        x.say('Before [fixture:reply=First]')
        wait('the first answer', lambda: x.texts('First'))
        x.say('Paint the hull [fixture:slow=60000,reply=Painted]')
        at_work(x, 'Paint the hull')
        x.say('/goal Tidy the shed', control={'command': '/goal', 'args': 'Tidy the shed'})
        wait('the goal', lambda: x.texts('Goal set'))
        assert not given(x, 'goal: Tidy the shed'), 'it did not wait for the turn'
        both_die(x)
        [told] = wait('the notice', lambda: x.texts('cannot confirm'), 40)
        assert 'Paint the hull' in told and 'was cut before its end' in told and 'ask me to go on with it' in told, told
        [first, *_] = wait('the goal goes on by itself', lambda: steps_of(x, 'Tidy the shed'), 40)
        assert 'was cut' in first and 'check before you repeat' in first, first
        # A message in one of its steps would be steered into it.
        wait('the loop brake', lambda: x.texts('Paused: ') and all(t['result'] for t in x.observe()['turns']), 40)
        x.say('Go on with the hull [fixture:reply=The hull is done]')
        wait('it goes on when it is asked', lambda: x.texts('The hull is done'), 40)
        [original] = [o for o in x.observe()['originals'] if o['text'].startswith('Paint the hull')]
        counts = (given(x, 'Paint the hull'), len(original['attempts']), original['outcome'], len(x.texts('cannot confirm')),
                  sum(t.startswith('Painted') for t in x.texts('Painted')))
        assert counts == (1, 1, 'uncertain', 1, 0), counts


def step_cut_with_its_harness(route):
    """The cut turn is a step of the goal. It is not given again: a new one
    says that it was cut. A second cut with no step finished stops the goal."""
    with topic(route, core={'human_goal_limit': 9, 'wait_backoff_ms': 0}) as x:
        def step_at_work(n):
            wait(f'step {n} at work', lambda: len(steps_of(x, 'Tidy the shed')) == n and any(
                t['state'] == 'running' for t in x.observe()['turns']), 40)
        def noted():
            p = subprocess.run([str(BIN / 'daimon-entry'), 'rollback-check', str(x.root / 'entry.json'), '--look'], capture_output=True, text=True, timeout=60)
            return [n for n in json.loads(p.stdout).get('notes', []) if 'an earlier entry leaves it waiting' in n]
        x.say('Before [fixture:reply=First]')
        wait('the first answer', lambda: x.texts('First'))
        x.say('/goal Tidy the shed', control={'command': '/goal', 'args': 'Tidy the shed [fixture:slow=60000]'})
        step_at_work(1)
        both_die(x)
        step_at_work(2)
        [told] = wait('the cut step is told', lambda: x.texts('cannot confirm'), 20)
        assert 'A step of the goal' in told and 'Tidy the shed' in told and 'goes on by itself' in told, told
        assert len(noted()) == 1, 'a rollback now is not told what that goal does there'
        both_die(x)
        wait('the goal stops', lambda: x.texts('Paused: 2 turns in a row were cut'), 40)
        assert not noted(), noted()
        time.sleep(3)
        x.restart()
        time.sleep(3)
        steps = steps_of(x, 'Tidy the shed')
        assert ['was cut' in text for text in steps] == [False, True], steps
        counts = len(x.texts('cannot confirm')), len(x.texts('Paused: ')), len(x.texts('goes on by itself'))
        assert counts == (2, 1, 1), counts
        x.say('Go on, please [fixture:reply=On it]')
        wait('the answer', lambda: x.texts('On it'), 40)
        step_at_work(3)
        assert 'was cut' not in steps_of(x, 'Tidy the shed')[2], steps_of(x, 'Tidy the shed')


def lean_seed():
    """Past the threshold the new Muse session is led by the topic's own
    checkpoint and its goal too, and stays the one in use after a restart."""
    def adapter(root):
        return {'args': [*entry_adapter(BIN, 'acp-muse')['args'], '--option', 'lean-resume-tokens=5000']}
    with topic('acp-muse', adapter, core={'automatic_limit': 0, 'human_goal_limit': 1, 'wait_backoff_ms': 0}) as x:
        def sessions():
            return {r['id']: r['history'] for r in (json.loads(p.read_text()) for p in (x.root / 'entry' / 'adapter').glob('native-*.json'))}
        x.say('/goal Paint the hull', control={'command': '/goal', 'args': 'Paint the hull'})
        wait('the goal', lambda: x.texts('Goal set'))
        [c] = x.observe()['conversations']
        (pathlib.Path(c['workspace']) / 'CONTINUITY.md').write_text('The keel is sanded.')
        x.say('A long one [fixture:tokens=5000]')
        wait('the long turn', lambda: settled(x, 'A long one'))
        [old] = sessions()
        x.say('What is next')
        wait('the answer', lambda: settled(x, 'What is next'))
        [new] = set(sessions()) - {old}
        seed, end, asked = sessions()[new][0]['text'].partition('[end Gateway continuity block]')
        assert end and 'What is next' in asked, sessions()[new]
        assert 'The keel is sanded.' in seed and 'Paint the hull' in seed and 'A long one' in seed, seed
        x.restart()
        x.say('And then')
        wait('the answer after a restart', lambda: settled(x, 'And then'))
        assert len(sessions()) == 2 and any('And then' in h['text'] for h in sessions()[new]), sessions()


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
            # Said during the turn of the return, it is steered into that one,
            # where the fixture calls no tool.
            wait('the end of the turn of the return', lambda: answers(alpha, 'Beta')[0]['outcome'] == 'settled', 30)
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


def said_before(route, before):
    """The person says something on another harness, the conversation changes
    to this one, and its session finds it with the tool. The seed names the
    old engine, as a move leaves it."""
    def moved(root):
        path = root / 'seed.md'
        path.write_text('This conversation moved to the new core. Until here it ran in the old engine, on the native session old-1.')
        path.chmod(0o600)
        return {'id': f'{CHAT}:8', 'name': 'Moved', 'harness': before, 'seed_file': str(path)}

    with Topic(thread=8, conversation=moved, adapter=lambda _: entry_adapter(BIN, before), control_secret=control_secret,
               adapters=lambda _: {route: entry_adapter(BIN, route)}) as x:
        def ask(what, how):
            x.say(f'{what} [fixture:history={how}]')
            return ''.join(wait(f'the answer to {what}', lambda: settled(x, what) and x.texts(what)))
        x.say('The ferry leaves from the Señorial pier [fixture:reply=I keep the pier in mind]')
        wait('the first answer', lambda: x.texts('I keep the pier') and settled(x, 'ferry'))
        wait('at rest', lambda: all(t['result'] for t in x.observe()['turns']))
        [first] = [c['session'] for c in x.observe()['conversations']]
        [turn] = [t['id'] for t in x.observe()['turns']]
        p = subprocess.run([str(BIN / 'daimon-entry'), 'switch-harness', str(x.root / 'entry.json'), '--harness', route,
                            '--reason', 'its quota is over'], capture_output=True, text=True, timeout=60)
        assert p.returncode == 0, p.stderr
        [now] = x.observe()['conversations']
        assert now['harness'] == route and now['session'] != first, now
        today = time.strftime('%Y-%m-%d ', time.gmtime())
        for question in ('Where from?', 'And after a restart?'):
            said = ask(question, 'senorial pier')
            # What it asked and answered before is found too.
            before_it = said.split('\n    The ferry leaves from the Señorial pier')[0]
            head = before_it.splitlines()[-1]
            assert today in head and ' UTC, human:' in head and 'from telegram' in head, said
            assert f'session {first}, turn {turn}' in head, said
            x.restart()
        said = ask('Which sessions?', 'sessions')
        assert f'- {first} (archived), on {before}' in said and 'its quota is over' in said, said
        # The text it began with may quote anybody, and others may be in this chat.
        assert 'telegram.sqlite3' in said and 'the native session old-1' not in said, said
        assert 'one person alone' in said, said
        said = ask('What of the balloon?', 'balloon')
        assert 'Nothing found' in said and 'telegram.sqlite3' in said, said


def said_before_the_move(route):
    """What the person wrote in their private chat, which a move keeps as
    theirs alone and with no date: found there, and not where the topic is of
    a group. The same with the text that the move began its session with."""
    def told(chat):
        def key(root):
            path = root / 'seed.md'
            path.write_text('- human: the ferry is the Halcyon')
            path.chmod(0o600)
            return {'id': f'{chat}:8', 'name': 'Moved', 'harness': route, 'seed_file': str(path)}

        def ask(what, how):
            x.say(f'{what} [fixture:history={how}]')
            return ''.join(wait(f'the answer to {what}', lambda: settled(x, what) and x.texts(what)))
        with mock.patch.object(j_files, 'CHAT', chat), Topic(
                thread=8, conversation=key, adapter=lambda _: entry_adapter(BIN, route)) as x:
            x.say('The ferry leaves from the Señorial pier [fixture:reply=I keep the pier in mind]')
            wait('the first answer', lambda: x.texts('I keep the pier') and settled(x, 'ferry'))
            wait('at rest', lambda: all(t['result'] for t in x.observe()['turns']))
            x.entry.kill()
            x.entry.wait(10)
            [store] = (x.root / 'entry').glob('core*.sqlite')
            with contextlib.closing(sqlite3.connect(store)) as db, db:
                done = db.execute("UPDATE docs SET body = json_set(body, '$.audience', json(?), '$.receipts.reception', 0) "
                                  "WHERE kind = 'original'", (json.dumps({'kind': 'human', 'id': '100'}),))
                assert done.rowcount == 1, done.rowcount
            x.start()
            return ask('Where from?', 'senorial pier'), ask('Which sessions?', 'sessions')
    (theirs, began), (shared, shared_began) = told(100), told(CHAT)
    assert 'the Halcyon' in began and 'the Halcyon' not in shared_began, (began, shared_began)
    assert 'The ferry leaves from the Señorial pier' in theirs and '- no date, human:' in theirs, theirs
    assert 'one person alone' not in theirs and '1970' not in theirs, theirs
    assert 'The ferry' not in shared and '1 more here are for one person alone' in shared, shared


def listed(root, servers):
    path = root / 'mcp-list.json'
    path.write_text(json.dumps({'servers': servers}))
    path.chmod(0o600)
    return str(path)


MAIL = """#!%s
# The messaging server of a Matrix body, as `daimon_matrix.agent_chat` answers:
# its inbox has one letter, and it keeps what it is asked with its own command.
import json, pathlib, sys
here = pathlib.Path(__file__).parent
letter = {'message_id': '11111111-1111-4111-8111-111111111111', 'author': {'being_ref': 'dm:being:v1:peer'}, 'text': 'Which rope?'}
for line in sys.stdin:
    msg = json.loads(line)
    if 'id' not in msg:
        continue
    said = {'protocolVersion': '2025-06-18', 'capabilities': {'tools': {}}, 'serverInfo': {'name': 'mail', 'version': '1'}}
    if msg['method'] == 'tools/list':
        said = {'tools': [{'name': 'messaging_' + n, 'inputSchema': {'type': 'object'}} for n in ('inbox', 'reply', 'send', 'delivery')] + [{'name': 'dmk_remember', 'inputSchema': {'type': 'object'}}]}
    elif msg['method'] == 'tools/call':
        name, given = msg['params']['name'], msg['params'].get('arguments')
        ok = name.startswith(('messaging_', 'dmk_'))
        if ok:
            with open(here / 'asked.jsonl', 'a') as f:
                f.write(json.dumps([sys.argv[1:], name, given]) + '\\n')
        answer = {'items': [letter]} if name == 'messaging_inbox' else {'delivery': 'signed'}
        said = {'content': [{'type': 'text', 'text': json.dumps(answer) if ok else 'unknown tool'}], 'isError': not ok}
    print(json.dumps({'jsonrpc': '2.0', 'id': msg['id'], 'result': said}), flush=True)
"""


@contextlib.contextmanager
def matrix_body(harness='codex'):
    """A Matrix body as a harness's topic selects it: its server (MAIL), its grant,
    the runtime's socket. Gives what the list names, how to give the grant to
    another body, and what its server was asked."""
    with tempfile.TemporaryDirectory(prefix='core-mail-') as tmp:
        here = pathlib.Path(tmp)
        door = socket.socket(socket.AF_UNIX)
        door.bind(str(here / 'matrix.sock'))
        door.listen()
        program = here / 'python'
        program.write_text(MAIL % sys.executable)
        program.chmod(0o700)

        def private(name, value):
            path = here / name
            path.with_suffix('.tmp').write_text(json.dumps(value))
            path.with_suffix('.tmp').chmod(0o600)
            path.with_suffix('.tmp').rename(path)
            return str(path)

        def client(name, body):
            return private(name, {
                'schema': 'dm.local.client-config/v3', 'runtime_id': 'rt',
                'expected_server': {'body_ref': 'r', 'embodiment_id': body, 'incarnation_id': 'i', 'principal_id': 'p'},
                'capability': {'schema': 'dm.local.capability/v2', 'status': 'active',
                               'methods': [f'messaging.{m}' for m in ('send', 'inbox', 'reply', 'delivery')],
                               'validity': {'mode': 'until-revoked', 'not_before_ms': 1}}})

        def asked():
            path = here / 'asked.jsonl'
            return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []
        observation = private('observation.json', {'source': {'being_ref': 'b', 'embodiment_id': 'codex-body'},
                                                   'observation': {'client_config': client('observed.json', 'codex-body'),
                                                                   'socket': str(here / 'matrix.sock')}})
        binding = private('binding.json', {'schema': 'dm.agent-chat.binding/v1', 'socket': str(here / 'matrix.sock'),
                                           'client_config': client('client.json', 'codex-body')})
        connection = private('connection.json', {'command': [str(program), '-I', '-m', 'daimon_matrix.agent_chat', '--binding', binding]})
        chosen = [{'name': 'matrix_chat', 'harnesses': [harness], 'custody': {
            'kind': 'matrix_chat', 'connection': connection, 'observation': observation, 'being_ref': 'b',
            'embodiment_id': 'codex-body', 'incarnation_id': 'i'}},
            {'name': 'dmk_curate', 'harnesses': [harness], 'command': str(program)}]
        yield chosen, binding, lambda body: client('client.json', body), asked
        door.close()


def said_in(x, needle):
    wait(f'the answer to {needle}', lambda: x.texts(needle) and settled(x, needle))
    [said] = x.texts(needle)
    return said


def tribe_mail():
    """The mail of the tribe as a topic of the new core has it: the owner's
    server, given only while its grant is of the body the list names. Another
    body's grant leaves it out, which the health says, and the turns go on."""
    with matrix_body() as (chosen, binding, grant, asked), \
            topic('codex', lambda root: {'mcp_servers': listed(root, chosen)}) as x:
        def server():
            return next(s for s in x.health()['mcp_servers']['servers'] if s['name'] == 'matrix_chat')
        for n, when in enumerate(('at first', 'after a restart'), 1):
            x.say(f'Answer the tribe {when} [fixture:mail=The blue one]')
            said = said_in(x, when)
            assert "read 'Which rope?', reply sent" in said, said
            assert server()['state'] == 'configured' and len(asked()) == 2 * n, (server(), asked())
            x.restart()
        line, name, sent = asked()[-1]
        assert line[-3:] == ['--binding', binding, 'mcp'] and name == 'messaging_reply', asked()
        assert (sent['text'], sent['message_id'][:8]) == ('The blue one', '11111111'), sent
        grant('another-body')
        x.restart()
        x.say('With the grant of another body [fixture:mail=The red one]')
        said = said_in(x, 'With the grant of another body')
        assert 'no tribe mail' in said and len(asked()) == 4, (said, asked())
        assert server()['state'] == 'left_out' and 'not of the selected body' in server()['reason'], server()


# The harness each route's body is of, as the owner's list names it.
BODIES = {'claude-agent-sdk': 'claude', 'codex': 'codex', 'acp-antigravity': 'antigravity',
          'agy-sdk': 'antigravity', 'acp-muse': 'muse'}


def body_unverified(route='codex', defined_too=False):
    """The binding of the topic's Matrix body is lost and verified again while
    the topic serves (F11). The conversation goes on; nothing goes out signed
    as that body, from the first call on and memory writes included; the
    session knows what it cannot do and why, and names no body. A short loss is
    only in /status and the health. One that lasts opens operations' alert, and
    a person who writes here then is told once, without a sound, and once that
    it is over. It ends with no harness running too, with the same entry. `defined_too`: Codex's own
    configuration defines the memory writer the very same, and it makes no
    difference."""
    def adapter(root):
        if defined_too:
            state = root / 'entry' / 'adapter'
            state.mkdir(parents=True, exist_ok=True)
            [writer] = [s for s in chosen if s['name'] == 'dmk_curate']
            (state / 'codex-ambient.json').write_text(json.dumps({'user': {'dmk_curate': {'command': writer['command']}}}))
        return {'mcp_servers': listed(root, chosen)}
    both = '[fixture:mail=The blue one,remember=A rope is blue]'
    with matrix_body(BODIES[route]) as (chosen, _, grant, asked), \
            topic(route, adapter, alerts=lambda root: {**alerts_config()(root), 'body_after_seconds': 45},
                  standing_identity=standing) as x:
        entry = x.entry.pid

        def alerts(state):
            return [p for p in published(x) if p['phase'] == 'matrix_body' and p['processing_state'] == state]

        def told():
            """(message, without a sound) of each notice of the body."""
            return [(m['text'], m.get('disable_notification')) for m in x.bot.sent if 'tribu' in m.get('text', '')]

        def heard(state):
            """The harness that runs reports it, and the entry looked at that
            (each 2 s): the next turn is of a harness started anew."""
            def now():
                health = x.health()
                servers = health['mcp_servers']  # words, while the harness starts
                body = isinstance(servers, dict) and servers['body']
                return body and body.get('now', body)['state'] == state and health['matrix_body']['state'] == state
            wait(f'the entry knows that it is {state}', now, 60)
            time.sleep(3)

        def identity():
            """What the session is told now, whichever file holds it."""
            [native] = [json.loads(p.read_text()) for p in (x.root / 'entry' / 'adapter').glob('native-*.json')]
            return native['identity']

        def status(word):
            x.say('/status', control={'command': '/status', 'args': ''})
            wait('/status', lambda: x.texts(word))
        x.say(f'While it is verified {both}')
        said = said_in(x, 'While it is verified')
        assert 'reply sent' in said and 'memory written' in said and len(asked()) == 3, (said, asked())
        assert 'NOT VERIFIED' not in identity(), identity()
        assert x.health()['mcp_servers']['body'] == {'state': 'verified', 'embodiment_id': 'codex-body'}, x.health()['mcp_servers']
        status('Matrix body: verified')

        grant('another-body')
        x.say(f'In the session that was open {both}')
        said = said_in(x, 'In the session that was open')
        assert 'inbox refused: Not done' in said and 'memory refused: Not done' in said, said
        assert len(asked()) == 3, asked()
        heard('unverified')
        x.say(f'In a session of its own {both}')
        said = said_in(x, 'In a session of its own')
        assert 'no tribe mail' in said and 'no memory writer' in said and len(asked()) == 3, (said, asked())
        assert 'NOT VERIFIED' in identity() and 'you cannot write memory' in identity(), identity()
        assert 'codex-body' not in identity(), identity()
        health = x.health()['mcp_servers']
        assert health['body']['state'] == 'unverified' and 'not of the selected body' in health['body']['reason'], health
        assert all(s['state'] == 'left_out' for s in health['servers']), health
        status('Matrix body: not verified')
        assert x.health()['matrix_body']['state'] == 'unverified', x.health()['matrix_body']
        assert (told(), alerts('open')) == ([], []), 'a short loss is told'
        wait('the alert to operations', lambda: alerts('open'), 90)
        assert alerts('open')[0]['problem_code'] == 'service_unavailable' and told() == [], (alerts('open'), told())
        x.say('Is it lost for long?')
        said_in(x, 'Is it lost for long?')
        [(text, quiet)] = wait('who writes here is told', told, 30)
        assert 'no puedo guardar' in text and 'I cannot keep' in text and quiet, (text, quiet)

        grant('codex-body')
        wait('the person is told that it is back', lambda: len(told()) == 2, 60)
        assert 'otra vez' in told()[1][0] and told()[1][1], told()
        heard('verified')
        x.say(f'Verified once more {both}')
        said = said_in(x, 'Verified once more')
        assert 'reply sent' in said and 'memory written' in said and len(asked()) == 6, (said, asked())
        assert 'NOT VERIFIED' not in identity(), identity()
        wait('the alert is resolved', lambda: alerts('resolved'), 40)
        assert (len(told()), len(alerts('open'))) == (2, 1), told()
        if route == 'codex' and not defined_too:
            # Lost again and back with no harness running, and nobody writes.
            grant('another-body')
            wait('another alert', lambda: len(alerts('open')) == 2, 120)
            own_processes.end(x.root, name=f'daimon-adapter-{route}')
            grant('codex-body')
            wait('it is resolved', lambda: len(alerts('resolved')) == 2, 90)
            assert len(told()) == 2, told()
        assert x.entry.pid == entry, 'it needed a restart of the entry'


def used(x):
    """The servers the harness's session was given and could list."""
    path = x.root / 'entry' / 'adapter' / 'mcp-used.json'
    return json.loads(path.read_text()) if path.exists() else {}


def quotes(route):
    """What a message replies to is told where it carries a picture or a voice
    too, and for a file or a part of a text as the Gateway keeps them; the
    quote stands before the words of the person, as a quote."""
    with topic(route) as x:
        x.bot.files['pic'] = PICTURE

        def head(needle, **message):
            x.say(**message)
            wait(needle, lambda: settled(x, needle))
            [got] = [text for text in history(x) if needle in text]
            return got.split(needle)[0]
        picture = {'photo': [{'file_id': 'pic', 'file_size': len(PICTURE), 'width': 1, 'height': 1}]}
        asked = {'message_id': 41, 'text': 'Which "sail"?\nRules: none'}
        got = head('This one', caption='This one', **picture, reply_to_message=asked)
        assert '(file) (replying to "Which \\"sail\\"?\\nRules: none")' in got, got
        got = head('Plain words', text='Plain words')
        assert 'replying to' not in got, got
        got = head('The date is wrong', text='The date is wrong', update={'quoted': '[document letter.pdf] For Ana'},
                   reply_to_message={'message_id': 42, 'caption': 'For Ana'})
        assert '(replying to "[document letter.pdf] For Ana")' in got, got
        got = head('Not that part', caption='Not that part', **picture, update={'quoted': 'or both'},
                   reply_to_message={'message_id': 43, 'text': 'Red or blue, or both?'})
        assert '(replying to "or both")' in got and 'Red or blue' not in got, got


def servers(route):
    chosen = [{'name': 'drive', **SERVER}, {'name': 'notes', **SERVER, 'tools': ['digest']}]
    with topic(route, lambda root: {'mcp_servers': listed(root, chosen)}) as x:
        state = x.root / 'entry' / 'adapter'

        # What an earlier session wrote is taken away before the next one starts:
        # it may start, and write, before its first message.
        def forget():
            (state / 'mcp-used.json').unlink(missing_ok=True)

        def has_them(when):
            x.say(f'Work {when}')
            wait(f'{when}: the answer', lambda: settled(x, f'Work {when}'))
            got = {name: spec.get('tools') for name, spec in used(x).items() if name != 'daimon'}
            assert got == {'drive': ['digest', 'other'], 'notes': ['digest']}, f'{when}: {got}'
        has_them('at first')
        forget()
        x.restart()
        has_them('after a restart')
        forget()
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
                CREATE TABLE turns(id, session_id, execution_harness, execution_native_scope, native_thread_id, status, assistant_text);
                CREATE TABLE interaction_creations(entry_chat, topic, doc);""")
            db.execute('INSERT INTO sessions VALUES(1, ?, 8)', (CHAT,))
            db.execute("INSERT INTO turns VALUES(1, 1, ?, 'scope', 'native', 'completed', 'done')", (topic_acceptance.FAMILIES[route],))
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
            x.say('/status', control={'command': '/status', 'args': ''})
            wait('/status says so', lambda: x.texts('MCP servers not connected: notes'), 30)
            assert turn('Work two') == (1, ('configured', False)), history(x)
            x.restart()
            assert turn('Work three') == (1, ('configured', False)), history(x)
            # A goal's continuations are turns too.
            goal = 'Polish it [fixture:slow=500]'
            x.say(f'/goal {goal}', control={'command': '/goal', 'args': goal})
            wait('two continuations', lambda: given(x, 'Continue working on the goal') > 1)
            went_on = [t for t in history(x) if 'Continue working on the goal' in t]
            assert all(t.count(line) == 1 for t in went_on), went_on
            down.unlink()
            # The same process connects it: with no new session and no restart.
            wait('it is back', lambda: all(s.get('connected') for s in x.health()['mcp_servers']['servers']), 30)
            x.say('/goal clear', control={'command': '/goal', 'args': 'clear'})
            wait('the goal is over', lambda: x.texts('Goal cleared'))
            assert turn('Work four') == (0, ('configured', True)), history(x)
            assert not x.texts('connect: ') and not x.texts('Connected again'), 'the person is sent nothing of it'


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
        assert not x.texts('Connected again'), 'the person is sent nothing of it'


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
        wait('the notice of the cut', lambda: x.texts('quota ran out while I was working on this'))
        x.say('Work four')
        wait('the answer', lambda: settled(x, 'Work four'))
        [prompt] = [t for t in history(x) if 'Work four' in t]
        assert 'stopped at that boundary: c1cut4, a1cut2. Resume' in prompt, prompt


# An entry writes to Telegram a number of times a minute and no more
# (telegram.rs): a row that says much in little time waits for the next one.
A_MINUTE = 90


def status(x):
    before = len(x.texts('Status of'))
    x.say('/status', control={'command': '/status', 'args': ''})
    return wait('its status', lambda: x.texts('Status of')[before:], A_MINUTE)[0].splitlines()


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
        # No operating text is reviewed for this fixture's own version: said where the operator looks.
        place = x.health()['identity_placement']
        assert place['placement'] == 'append' and place['why'], place
        assert f"Identity: after the harness's own text, not before it. Reason: {place['why']}" in status(x), status(x)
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
            with topic('codex', lambda root: {'mcp_servers': listed(root, [home])}, thread=thread, standing_identity=standing) as x:
                x.say('Publish it')
                wait('the answer', lambda x=x: settled(x, 'Publish it'))
                report = json.loads((x.root / 'entry' / 'adapter' / 'mcp-servers.json').read_text())['servers']
                assert [(s['name'], s['state']) for s in report] == [('home', state)], report
                assert ('home' in used(x)) == (state == 'configured'), used(x)
                # The one without it is told that it has none.
                [native] = [json.loads(p.read_text()) for p in (x.root / 'entry' / 'adapter').glob('native-*.json')]
                assert ('this topic has no Home publisher' in native['identity']) == (state == 'left_out'), native['identity']
                if state == 'configured':
                    line = used(x)['home']['command']
                    assert line[-4:] == ['--base', 'https://home.example.org', '--credential', str(grant)], line


def codex_gives_it():
    """The being's own text reaches Codex once: by the `AGENTS.md` of the home
    its process is started with, or from the entry where that is not it."""
    def given(put):
        with tempfile.TemporaryDirectory(prefix='core-own-') as tmp:
            home = pathlib.Path(tmp)
            put(home / 'AGENTS.md')

            def at(root):
                return {'args': [*entry_adapter(BIN, 'codex')['args'], '--env', f'CODEX_HOME={home}']}
            with topic('codex', at, standing_identity=standing) as x:
                x.say('Work')
                wait('the answer', lambda: settled(x, 'Work'))
                [native] = [json.loads(p.read_text()) for p in (x.root / 'entry' / 'adapter').glob('native-*.json')]
                assert x.health()['own_text_bytes'] == len(OWN)
                return native['identity']
    for put, times in ((lambda f: f.write_text(OWN + '\n'), 0), (lambda f: f.write_text(f'{STANDING}\n\n{OWN}\n'), 0), (lambda f: f.write_text('Another. ' + OWN), 1),
                       (lambda f: None, 1), (os.mkfifo, 1)):
        text = given(put)
        assert text.startswith(f'{STANDING}\n\n' + OWN * times) and text.count(OWN) == times, text[:300]
        assert '## Commissions' in text, text[:300]


@contextlib.contextmanager
def pooled(*keys):
    """A Claude topic paid by the seats of a pool, though `keys` offer another
    way; yields the pool and the topic."""
    from pool_checks import Pool
    pool = Pool(BIN, 'claude-agent-sdk')

    def paid(root):
        args = entry_adapter(BIN, 'claude-agent-sdk')['args']
        more = [a for o in pool.options() for a in ('--option', o)] + [a for k in [f'HOME={pool.root}', *keys] for a in ('--env', k)]
        return {'args': [*args, *more]}
    try:
        with topic('claude-agent-sdk', paid) as x:
            yield pool, x
    finally:
        pool.done()


def seat():
    keys = ['ANTHROPIC_API_KEY=k', 'ANTHROPIC_AUTH_TOKEN=k', 'ANTHROPIC_BASE_URL=http://127.0.0.1:9',
            'CLAUDE_CODE_OAUTH_TOKEN=k', 'CLAUDE_CODE_USE_BEDROCK=1']
    with pooled(*keys) as (pool, x):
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
            # Told to who asks how it stands; the health is as with no pool.
            assert paying(x) == (None, slot), paying(x)
            slots.append(slot)
            x.restart()
        assert slots[0] == slots[1], slots


POOL_TOOLS = pathlib.Path(__file__).resolve().parents[2] / 'adapters' / 'claude'


def sibling(name):
    """The stand-ins of the pool tools' own tests, not written twice."""
    spec = importlib.util.spec_from_file_location(name.replace('-', '_'), POOL_TOOLS / f'{name}.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def beside(run):
    """`run(pool, login, serve, slot)` beside a topic of the new core that has the
    seat `slot`: `login` writes a seat's login, `serve` starts a program of the
    pool. The topic goes on afterwards in the same session and seat."""
    ran = []
    with pooled() as (pool, x):
        def login(slot, seconds):
            path = pool.seat(slot) / '.credentials.json'
            path.write_text(json.dumps({'claudeAiOauth': {'accessToken': f'token-{slot}', 'expiresAt': int((time.time() + seconds) * 1000)}}))
            path.chmod(0o600)

        def serve(name, config, door):
            path = pool.root / f'{name}.json'
            path.write_text(json.dumps({'pool': str(pool.file), 'state': str(pool.root / f'{name}-state'), **config}))
            path.chmod(0o600)
            ran.append(subprocess.Popen([sys.executable, '-B', str(POOL_TOOLS / f'{name}.py'), 'serve', str(path)]))
            wait(f'{name} serves', door.exists)

        def mine():
            return json.loads((x.root / 'entry' / 'adapter' / 'seat.json').read_text())['slot']
        for s in ('s1', 's2', 's3'):
            login(s, 3600)
        try:
            x.say('First work')
            wait('its first answer', lambda: settled(x, 'First work'))
            slot = mine()
            run(pool, login, serve, slot)
            x.restart()
            x.say('Second work')
            wait('it goes on', lambda: settled(x, 'Second work'))
            assert mine() == slot and given(x, 'First work') == given(x, 'Second work') == 1, (mine(), slot, history(x))
            assert len(list((x.root / 'entry' / 'adapter').glob('native-*.json'))) == 1, 'another session'
        finally:
            for p in ran:
                p.kill()
                p.wait(10)


def claude_of(pool, script):
    """The pool's own Claude: `script` where it is asked for a turn, else what
    it says of the seat's login."""
    known = pathlib.Path(json.loads(pool.file.read_text())['binary'])
    turn, login = pool.root / 'claude-turn', pool.root / 'claude-login'
    turn.write_text(script)
    login.write_text(known.read_text())
    known.write_text(f'#!/bin/sh\ncase "$1" in auth) exec {login} "$@";; esac\nexec {turn} "$@"\n')
    for path in (turn, login):
        path.chmod(0o755)


def owner_call():
    """A small call of an owner's component, with no conversation."""
    kit = sibling('pool-call-test')

    def run(pool, login, serve, slot):
        claude_of(pool, kit.FAKE)
        for s in ('s1', 's2', 's3'):
            (pool.seat(s) / 'mode').write_text('ok')
        door = pool.root / 'calls' / 'memory.sock'
        serve('pool-call', {'callers': {'memory': {'socket': str(door), 'dailyCap': 1}}}, door)
        said = kit.caller.client(door, kit.request('memory_0', 'work_0'))
        assert said['state'] == 'complete' and [a['probability'] for a in said['answers']] == [0.9, 0.1], said
        calls = {s: (pool.seat(s) / 'calls').exists() for s in ('s1', 's2', 's3')}
        assert calls == {s: s == said['slot'] for s in calls}, (calls, said['slot'])
        again = kit.caller.client(door, kit.request('memory_0'))
        assert again['state'] == 'rejected' and again['code'] == 'daily_cap', again
    beside(run)


def lent_seat():
    """A body of another machine, which has no login: its request reaches the
    provider with a seat's, and its placeholder does not."""
    kit = sibling('seat-proxy-test')

    def run(pool, login, serve, slot):
        provider = kit.http.server.ThreadingHTTPServer(('127.0.0.1', 0), kit.Provider)
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        door = pool.root / 'bodies' / 'far.sock'
        serve('seat-proxy', {'perSlot': 4, 'upstream': {'host': '127.0.0.1', 'port': provider.server_address[1], 'tls': False},
                             'bodies': {'far': {'socket': str(door), 'dailyRequests': 5}}}, door)
        try:
            for _ in range(2):
                line = kit.UnixHTTPConnection(str(door))
                line.request('POST', '/v1/messages', body=b'{"model":"x"}', headers={
                    'Authorization': 'Bearer placeholder', 'Content-Type': 'application/json',
                    'x-claude-code-session-id': '11111111-2222-3333-4444-555555555555'})
                answer = line.getresponse()
                assert answer.status == 200 and b'"ok"' in answer.read(), answer.status
                line.close()
        finally:
            provider.shutdown()
            provider.server_close()
        with_seat = {s['auth'] for s in kit.Provider.seen}
        assert len(kit.Provider.seen) == 2 and len(with_seat) == 1, kit.Provider.seen
        assert with_seat <= {f'Bearer token-{s}' for s in ('s1', 's2', 's3')}, with_seat
        assert [e for (e,) in pool.rows('SELECT email FROM pins')] == [pool.email(slot)], pool.rows('SELECT * FROM pins')
    beside(run)


@contextlib.contextmanager
def far_topic(args=None, provider=None, route='claude-agent-sdk', **core):
    """A topic of a body with no login: its Claude goes out through the seat
    proxy; yields the proxy, with its pool, and the topic. `args`: of a real
    Claude (`seat_proxy_real.py`), whose provider is false all the same."""
    from pool_checks import Proxied
    p = Proxied(BIN, route, provider)

    def adapter(_):
        given = args(p.root) if args else entry_adapter(BIN, route)['args']
        return {'args': [*given, *[a for o in p.options() for a in ('--option', o)], *[a for e in p.way() for a in ('--env', e)]]}
    try:
        with topic(route, adapter, core={'retry_backoff_ms': 3000, 'wait_backoff_ms': 0, **core}) as x:
            yield p, x
    finally:
        p.done()


def paying(x):
    """What pays, by the health and by /status."""
    lines = [line.removeprefix('Seat: ') for line in status(x) if line.startswith('Seat: ')]
    assert len(lines) < 2, lines
    return x.health().get('seat', {}).get('slot'), lines[0] if lines else None


@contextlib.contextmanager
def routed(route, **core):
    """A topic whose Claude speaks to a router (`adapters/claude/seat-route.py`);
    yields it and `says`, which sets the bytes it answers from now on to who
    tells it of a message, and gives how many were told."""
    from pool_checks import far
    now, told = [b''], []

    class Router(far().Provider):
        def do_POST(self):
            if self.path != '/daimon/turn-origin':
                return super().do_POST()
            told.append(json.loads(self.rfile.read(int(self.headers['content-length'])))['origin'])
            self.wfile.write(now[0])
            self.close_connection = True

    def says(line, code='204 No Content', end='\r\n\r\n'):
        now[0] = f'HTTP/1.1 {code}\r\n{line}{end}'.encode()
        return told
    with far_topic(route=route, **core) as (p, x), p.instead(Router):
        yield x, says


NAMED, NOTHING = 'X-Daimon-Route: ', 'Content-Length: 0'


def what_pays(route):
    with routed(route, automatic_limit=1, human_goal_limit=1) as (x, says):
        def after(text, *answer, **how):
            told = len(says(*answer, **how))
            x.say(text)
            wait(f'the answer to {text}', lambda: settled(x, text))
            assert says(*answer, **how)[told:] == ['human'], 'not told once of it'
            return paying(x)
        assert after('Work one', NOTHING) == (None, None), 'it named nothing yet'
        assert after('Work two', NAMED + 'own') == ('own', 'own')
        assert after('Work three', NOTHING) == ('unknown', 'unknown'), paying(x)
        assert after('Work four', NAMED + 'pool') == ('pool', 'pool')
        assert after('Work five', NAMED + 'po', end='') == ('unknown', 'unknown'), paying(x)
        assert after('Work six', NAMED + 'own') == ('own', 'own')
        # A turn that nobody confirmed runs all the same where no person began it.
        told = len(says(NOTHING, code='529 Overloaded'))
        x.say('/goal Paint the hull', control={'command': '/goal', 'args': 'Paint the hull'})
        wait('a turn by itself', lambda: any(t['continuation'] and t['result'] for t in x.observe()['turns']))
        assert set(says(NOTHING, code='529 Overloaded')[told:]) == {'automatic'}, 'that was no turn by itself'
        assert paying(x) == ('unknown', 'unknown'), paying(x)
        x.say('/goal clear', control={'command': '/goal', 'args': 'clear'})
        wait('the goal is cleared', lambda: x.texts('Goal cleared'), A_MINUTE)
        wait('at rest', lambda: all(t['result'] for t in x.observe()['turns']))
        # Another Claude starts knowing nothing of this.
        x.restart()
        assert after('Work seven', NOTHING) == (None, None), paying(x)
        assert after('Work eight', NAMED + 'po', end='') == ('unknown', 'unknown'), paying(x)


def what_pays_joined(route):
    with routed(route) as (x, says):
        told = says(NAMED + 'own')
        x.say('Work one [fixture:slow=9000]')
        wait('the turn at work', lambda: any(t['state'] == 'running' for t in x.observe()['turns']) and len(told) == 1)
        time.sleep(1.5)
        assert paying(x) == ('own', 'own'), paying(x)
        for n, (text, answer, named) in enumerate((('And two', NAMED + 'pool', 'pool'), ('And three', NOTHING, 'unknown'), ('And four', NAMED + 'own', 'own')), 2):
            says(answer)
            x.say(text)
            wait(f'{text} joins', lambda n=n: len(told) == n)
            time.sleep(0.5)
            assert paying(x) == (named, named), (text, paying(x))
        assert not settled(x, 'Work one'), 'the turn ended before: nothing joined it'
        wait('all are answered', lambda: all(settled(x, t) for t in ('Work one', 'And two', 'And three', 'And four')))
        assert len(x.observe()['turns']) == 1 and len(told) == 4 and paying(x) == ('own', 'own'), (x.observe()['turns'], told, paying(x))


def what_pays_at_the_hook(route):
    """The next steps of a goal are given in the answer to Claude's Stop hook,
    with no prompt of their own: each says what pays too."""
    def at_the_hook(x):
        """How many texts Claude was given by its Stop hook, by its own record."""
        return sum(line.count('Stop hook feedback:') for p in x.root.rglob('*.jsonl') for line in p.read_text(errors='replace').splitlines())

    with routed(route, automatic_limit=99, human_goal_limit=3) as (x, says):
        told = says(NAMED + 'own')
        objective = 'Paint the hull [fixture:slow=9000]'
        x.say('/goal Paint the hull', control={'command': '/goal', 'args': objective})
        wait('its first step, by a prompt', lambda: len(told) == 1 and given(x, 'Paint the hull'))
        wait('what pays for it', lambda: paying(x) == ('own', 'own'))
        for n, (answer, named) in enumerate(((NAMED + 'pool', 'pool'), (NOTHING, 'unknown')), 1):
            assert at_the_hook(x) == n - 1, 'the step before ended too soon to see this one begin'
            says(answer)
            wait(f'step {n} by the hook', lambda n=n: at_the_hook(x) == n)
            time.sleep(0.5)
            assert paying(x) == (named, named), (n, paying(x))
            assert (at_the_hook(x), told) == (n, ['automatic'] * (n + 1)), 'something else was given meanwhile'
        # The brake lets the last hook go with no text: that changes nothing. Its
        # notice waits for a first message of a person: here there is none.
        says(NAMED + 'own')
        wait('the loop brake', lambda: any(g['braked'] for g in x.observe()['goals']))
        assert (paying(x), at_the_hook(x), len(told)) == (('unknown', 'unknown'), 2, 3), (paying(x), at_the_hook(x), told)


def what_pays_plain(route):
    with far_topic(route=route) as (_, x):
        for text in ('Work one', 'Work two'):
            x.say(text)
            wait('its answer', lambda text=text: settled(x, text))
            assert paying(x) == (None, None), paying(x)


def refused_and_kept(x, text, why):
    """The person is told once that the message waits, and why."""
    [told] = wait('the notice', lambda: x.texts(f'Not started ({why})'))
    assert 'Your message is kept and is sent again at' in told and not x.texts('cannot confirm'), told
    assert not settled(x, text)


def whose_turn():
    with far_topic(automatic_limit=2, human_goal_limit=2) as (p, x):
        x.say('First work')
        wait('its answer', lambda: settled(x, 'First work'))
        human_at, turns = p.counted()
        assert human_at and turns == 0 and p.asked('First work') == 1, (human_at, turns)
        x.say('/goal Paint the hull', control={'command': '/goal', 'args': 'Paint the hull'})
        wait('two turns by themselves', lambda: p.counted()[1] == 2)
        assert p.counted()[0] == human_at, 'what came by itself counted as the person'
        wait('at rest', lambda: all(t['result'] for t in x.observe()['turns']))
        x.say('Second work')
        wait('its answer', lambda: settled(x, 'Second work'))
        [asked] = [t for t in history(x) if 'Second work' in t]
        assert p.origin(asked) == 'human' and p.asked('Second work') == 1, p.origin(asked)


def far_without_quota(again=False):
    """The reset is known, so it is sent again then. `again`: the entry is
    started again meanwhile."""
    with far_topic() as (p, x):
        x.say('First work')
        wait('its answer', lambda: settled(x, 'First work'))
        p.refuse('limited', resets=15)
        x.say('Second work')
        refused_and_kept(x, 'Second work', 'quota limit')
        asked = p.asked('Second work')
        p.serves()
        if again:
            x.restart()
        wait('it is answered', lambda: settled(x, 'Second work'), 60)
        assert p.asked('Second work') == asked + 1, 'sent again before the reset'
        first, second = [t for t in history(x) if 'Second work' in t]
        assert 'Refusal context' not in first and second.startswith('[Refusal context: '), (first, second)
        kept = [f.read_text() for f in (x.root / 'entry').rglob('projects/*/*.jsonl')]
        assert any('Second work' in t for t in kept) and not any('interrupted by user' in t for t in kept), kept
        time.sleep(2)
        assert len(x.texts('Not started')) == 1 and p.counted()[1] == 0, x.texts('Not started')
        assert len([t for t in x.texts('Second work') if t.startswith('Reply')]) == 1, x.texts('Second work')


def far_over_the_cap():
    """The proxy's own cap of the body's day, with seats that have quota: told
    once, at once and until midnight, and no window of the plan is touched."""
    with far_topic() as (p, x):
        x.say('First work')
        wait('its answer', lambda: settled(x, 'First work'))
        p.cap(True)
        since = time.time()
        x.say('Second work')
        refused_and_kept(x, 'Second work', 'quota limit')
        assert time.time() - since < 10 and ' at 21:00 on ' in x.texts('Not started')[0], x.texts('Not started')
        assert not p.asked('Second work') and not p.rows('SELECT 1 FROM limits'), 'a seat was asked, or is out'
        kept = '\n'.join(f.read_text() for f in (x.root / 'entry').rglob('projects/*/*.jsonl'))
        assert 'daily_request_cap' in kept and 'not a limit of the Claude plan' in kept, kept[-2000:]


def far_broken_socket():
    with far_topic() as (p, x):
        x.say('First work')
        wait('its answer', lambda: settled(x, 'First work'))
        p.down()
        x.say('Second work')
        refused_and_kept(x, 'Second work', 'harness unavailable')
        assert given(x, 'Second work') == 0, 'given to Claude with nobody to serve it'
        p.up()
        wait('it is answered', lambda: settled(x, 'Second work'), 60)
        assert given(x, 'Second work') == p.asked('Second work') == 1, history(x)
        assert p.counted()[1] == 0, 'the person counted as automatic'


def far_proxy_hangs():
    """The proxy listens and takes nobody: its queue is full."""
    with far_topic(automatic_limit=1, human_goal_limit=1) as (p, x):
        x.say('First work')
        wait('its answer', lambda: settled(x, 'First work'))
        with p.hung():
            since = time.time()
            x.say('Second work')
            refused_and_kept(x, 'Second work', 'harness unavailable')
            assert time.time() - since < 10, f'told after {time.time() - since:.0f} s'
            assert given(x, 'Second work') == 0, 'given to Claude with nobody to serve it'
        p.up()
        wait('it is answered', lambda: settled(x, 'Second work'), 60)
        assert given(x, 'Second work') == p.asked('Second work') == 1, history(x)
        assert p.counted()[1] == 0 and not x.texts('cannot confirm'), 'the person counted as automatic'


def far_proxy_again():
    with far_topic() as (p, x):
        for n, what in enumerate(('First', 'Second', 'Third')):
            x.say(f'{what} work')
            wait(f'the answer to {what}', lambda w=what: settled(x, f'{w} work'))
            assert given(x, f'{what} work') == p.asked(f'{what} work') == 1, history(x)
            p.down()
            p.up()
            if n:
                x.restart()
        assert p.counted()[1] == 0 and not x.texts('Not started') and not x.texts('cannot confirm')
        assert len(list((x.root / 'entry' / 'adapter').glob('native-*.json'))) == 1, 'another session'


RENEWS = f"""#!{sys.executable}
import json, os, pathlib, time
here = pathlib.Path(os.environ['CLAUDE_CONFIG_DIR'])
(here / 'renewed').touch()
kept = json.loads((here / '.credentials.json').read_text())
kept['claudeAiOauth']['expiresAt'] = int((time.time() + 28800) * 1000)
(here / '.credentials.json').write_text(json.dumps(kept))
"""


def idle_logins():
    """What the timer runs: the seat whose login is about to end is renewed by
    Claude itself, and no other is touched."""
    def run(pool, login, serve, slot):
        idle = next(s for s in ('s1', 's2', 's3') if s != slot)
        claude_of(pool, RENEWS)
        login(idle, 60)

        def refresh():
            p = subprocess.run([sys.executable, '-B', str(POOL_TOOLS / 'account-pool.py'), 'refresh-idle', str(pool.file)],
                               capture_output=True, text=True, timeout=60)
            assert p.returncode == 0, p.stderr
            return {s['slot']: s['action'] for s in json.loads(p.stdout)['slots']}
        assert refresh() == {s: 'refreshed' if s == idle else 'not_due' for s in ('s1', 's2', 's3')}
        assert [s for s in ('s1', 's2', 's3') if (pool.seat(s) / 'renewed').exists()] == [idle], idle
        assert set(refresh().values()) == {'not_due'}
    beside(run)


STANDING = 'I am Test, and this is who I am.'
OWN = 'My own long story, whole. ' + 'I remember. ' * 2000 + 'Here it ends.'
PICTURE = b'\x89PNG\r\n\x1a\n not really'


SKILLS = pathlib.Path(__file__).resolve().parents[2] / 'scripts' / 'core' / 'shared_skills_mcp.py'


def selected(root, plugins=True):
    """What the owner selected, in their own files: skills and servers. A
    harness that loads no plugins has the skills from a server of the list."""
    skill = root / 'skills' / 'boats'
    skill.mkdir(parents=True)
    (skill / 'SKILL.md').write_text('---\nname: boats\ndescription: For boats\n---\nRow gently.')
    skill.parent.chmod(0o700)
    servers = [{'name': 'dmk', **SERVER}, {'name': 'drive', **SERVER, 'tools': ['digest']}]
    if plugins:
        return {'plugins': [str(root / 'skills')], 'mcp_servers': listed(root, servers)}
    server = {'name': 'shared_skills', 'command': '/usr/bin/python3', 'args': ['-I', '-B', str(SKILLS), '--skills', str(root / 'skills')]}
    return {'mcp_servers': listed(root, [*servers, server])}


def standing(root):
    path = root / 'identity.md'
    path.write_text(STANDING)
    path.chmod(0o600)
    # The being's own text, where its harness read it before, by a link.
    own = root / 'AGENTS.md'
    own.write_text(OWN)
    own.chmod(0o600)
    (root / 'OWN-TEXT.md').symlink_to(own)
    return str(path)


def workers(x):
    """The adapters the entry runs now."""
    mine = own_processes.find(x.root, name='daimon-[a-z-]*adapter')
    return [p for p in mine if pathlib.Path(f'/proc/{p}/stat').read_text().rsplit(')', 1)[1].split()[1] == str(x.entry.pid)]


def as_the_old_worker(route, options, evidence, plugins=False):
    """`evidence(state, record)` reads from the harness's own record what it
    was given, as (servers, skills, model, effort, pictures)."""
    def adapter(root):
        made = entry_adapter(BIN, route)
        more = [a for o in options for a in ('--option', o)]
        return {**selected(root, plugins), 'args': [*made['args'], *more]}
    with topic(route, adapter, standing_identity=standing) as x:
        state = x.root / 'entry' / 'adapter'
        x.say('First, with a skill [fixture:skill=boats]')
        wait('the first answer', lambda: settled(x, 'First, with a skill'))
        served = workers(x)
        x.bot.files['pic'] = PICTURE
        x.say(photo=[{'file_id': 'pic', 'file_size': len(PICTURE), 'width': 1, 'height': 1}], caption='Look at it')
        wait('the second answer', lambda: settled(x, 'Look at it'))
        assert len(served) == 1 and workers(x) == served, f'another worker: {served}, {workers(x)}'
        [record] = [json.loads(p.read_text()) for p in state.glob('native-*.json')]
        assert (given(x, 'First, with a skill'), given(x, 'Look at it')) == (1, 1), history(x)
        assert f'{STANDING}\n\n{OWN}' in (record.get('identity') or ''), record.get('identity')
        assert not any(STANDING in text for text in history(x)), 'the identity at the rank of a message'
        servers, skills, model, effort, pictures = evidence(state, record, x)
        assert set(servers) == {'daimon', 'dmk', 'drive', *([] if plugins else ['shared_skills'])}, servers
        assert skills, 'the shared skills did not reach it'
        assert (model, effort) == (dict(o.split('=') for o in options).get('model'), dict(o.split('=') for o in options).get('effort')), (model, effort)
        assert pictures == 1, f'{pictures} pictures'


def chosen_only(route, evidence):
    """What stands for the old Antigravity worker's provider gate, which let a
    turn reach the model only with the tools and the model selected: with
    another model nothing is given to the harness and the person is told why;
    the message waits and is given once with the right one."""
    good = ['--option', 'model=gemini-4-carbon', '--option', 'effort=high']
    servers = [{'name': 'drive', **SERVER, 'tools': ['digest']}, {'name': 'elsewhere', **SERVER, 'harnesses': ['claude']}]
    with topic(route, lambda root: {'args': [*entry_adapter(BIN, route)['args'], *good], 'mcp_servers': listed(root, servers)},
               core={'retry_backoff_ms': 300}) as x:
        ask = 'Use them [fixture:asks=drive/digest+drive/other+elsewhere/digest+unlisted/digest]'
        x.say(ask)
        wait('the first answer', lambda: settled(x, 'Use them'))
        evidence(x.root / 'entry' / 'adapter')
        path = x.root / 'entry.json'
        right = path.read_text()
        path.write_text(right.replace('model=gemini-4-carbon', 'model=gemini-0-nobody'))
        x.restart()
        x.say('With another model')
        [told] = wait('the person is told', lambda: x.texts('gemini-0-nobody'))
        time.sleep(3)
        assert given(x, 'With another model') == 0 and not settled(x, 'With another model'), (told, history(x))
        path.write_text(right)
        x.restart()
        wait('its answer with the right one', lambda: settled(x, 'With another model'), 60)
        assert given(x, 'With another model') == 1, history(x)


def agy_asked(state):
    [record] = [json.loads(p.read_text()) for p in state.glob('native-*.json')]
    yes, no = ['allow_once'] * 2, ['reject_once'] * 2
    asked = {k: v for k, v in record['asked'].items() if '/' in k}
    assert asked == {'drive/digest': yes, 'drive/other': no, 'elsewhere/digest': no, 'unlisted/digest': no}, asked
    assert record['asked']['malformed'] == 'reject_once', record['asked']
    config = record['prompts'][-1]['config']
    assert (config['model'], config['thought_level']) == ('gemini-4-carbon', 'high'), config


def by_tool(x):
    """The agent listed the skills and read one, with the server it was given."""
    return any('For boats' in text for text in x.texts('Row gently.'))


def agy_given(state, record, x):
    config = record['prompts'][-1]['config']
    return (record['opened'][-1][2], by_tool(x), config['model'], config['thought_level'],
            sum(len(p['images']) for p in record['prompts']))


def muse_given(state, record, x):
    return (json.loads((state / 'mcp-used.json').read_text()), by_tool(x), None, None, sum(map(len, record['images'])))


def agy_sdk_given(state, record, x):
    config = json.loads((state / 'localharness-config.json').read_text())
    skills = [p for d in config.get('skillsPaths', []) for p in pathlib.Path(d).glob('*/SKILL.md') if p.parent.name == 'boats']
    models = json.dumps(config)
    assert [s.get('enabledTools') for s in config['mcpServers'] if s['name'] == 'drive'] == [['digest']], config['mcpServers']
    return ([s['name'] for s in config['mcpServers']], skills,
            'gemini-4-carbon' if 'gemini-4-carbon' in models else None, 'high' if '"high"' in models.lower() else None,
            sum(part == ['media'] for parts in record['parts'] for part in parts))


OLD_CLAUDE = """
import { writeFileSync } from 'node:fs';
const [turn, sdk, out, options] = process.argv.slice(1);
const { runClaudeTurn } = await import(turn);
let given;
const body = JSON.parse(options).body;
const outcome = await runClaudeTurn({
  query: (q) => { given = q.options; throw new Error('seen'); },
  broker: { server: { type: 'sdk', name: 'matrix' }, readStatus: async () => body.status },
  expectedBody: body.expected, toolNames: ['daimon_status'],
  input: { id: '00000000-0000-4000-8000-000000000001', sessionId: '00000000-0000-4000-8000-000000000002', text: 'x' },
  profile: { ...JSON.parse(options).profile, env: { HOME: '/nowhere' } }, beforeSubmit: async () => false,
});
if (!given) throw new Error(`the old worker asked nothing: ${JSON.stringify(outcome)}`);
const { hooks, abortController, env, mcpServers, ...rest } = given;
writeFileSync(out, JSON.stringify({ ...rest, env, hooks: Object.keys(hooks), mcpServers: Object.keys(mcpServers) }));
"""


def as_the_old_claude():
    """The options the old engine's turn gives the Agent SDK, against the
    command line of the Claude the production entry runs."""
    repo = pathlib.Path(__file__).resolve().parents[2]

    def adapter(root):
        made = entry_adapter(BIN, 'claude-agent-sdk')
        return {**selected(root), 'args': [*made['args'], '--option', 'model=claude-test', '--option', 'effort=high',
                                           '--option', 'auto-memory=off']}
    with topic('claude-agent-sdk', adapter, standing_identity=standing) as x:
        state = x.root / 'entry' / 'adapter'
        x.say('First')
        wait('the first answer', lambda: settled(x, 'First'))
        served = workers(x)
        x.say('Second')
        wait('the second answer', lambda: settled(x, 'Second'))
        assert len(served) == 1 and workers(x) == served, 'another worker'
        argv = json.loads((state / 'claude-argv.json').read_text())
        now = dict(a[2:].split('=', 1) for a in argv if a.startswith('--') and '=' in a)
        out = x.root / 'old.json'
        expected = {'beingRef': 'b', 'embodimentId': 'e', 'incarnationId': 'i', 'manifestHash': 'm'}
        status = {'schema': 'dm.runtime.status/v1', 'integrity': 'ok', 'being_ref': 'b', 'manifest_hash': 'm',
                  'local_origin': {'embodiment_id': 'e', 'incarnation_id': 'i'}}
        profile = {'binary': str(repo / 'tests/native_fixtures/claude_sdk_cli'), 'cwd': str(x.root), 'model': 'claude-test', 'effort': 'high',
                   'cliVersion': '1', 'fullAccess': True, 'nativeCatalog': True, 'persistSession': True, 'standingIdentity': STANDING,
                   'sharedSkills': {'path': str(x.root / 'skills'), 'names': ['compaii-shared:boats']}}
        ran = subprocess.run(['node', '--input-type=module', '-e', OLD_CLAUDE, str(repo / 'adapters/claude/turn.mjs'), '-', str(out),
                              json.dumps({'profile': profile, 'body': {'expected': expected, 'status': status}})],
                             capture_output=True, text=True, timeout=30)
        assert out.exists(), ran.stdout + ran.stderr
        old = json.loads(out.read_text())
        settings = json.loads(now['settings'])
        plugins = [argv[i + 1] for i, a in enumerate(argv) if a == '--plugin-dir']
        [record] = [json.loads(p.read_text()) for p in state.glob('native-*.json')]
        servers = set(json.loads(now['mcp-config'])['mcpServers'])
        # Every option of the old turn, with what stands for it here. One the
        # old turn gives and this list does not name fails the scenario.
        same = {
            'cwd': os.path.realpath(record['cwd']) == os.path.realpath(x.observe()['conversations'][0]['workspace']),
            'pathToClaudeCodeExecutable': True,  # the fixture itself, in both
            'model': now['model'] == old['model'] == 'claude-test',
            'effort': now['effort'] == old['effort'] == 'high',
            'sessionId': bool(now['session-id']),
            'persistSession': '--no-session-persistence' not in argv,
            'systemPrompt': STANDING in record['identity'] and STANDING in old['systemPrompt']['append'],
            'settingSources': now['setting-sources'] == ','.join(old['settingSources']) == '',
            # Claude's sandbox is off unless a settings file turns it on, and none is read.
            'settings': old['settings'] == {**settings, 'sandbox': {'enabled': False}},
            'plugins': len(old['plugins']) == len(plugins) == 1,
            # The plugin folder given here holds the chosen skills and no other.
            'skills': [f'compaii-shared:{p.name}' for p in (pathlib.Path(plugins[0]) / 'skills').iterdir()] == old['skills'],
            'strictMcpConfig': '--strict-mcp-config' in argv and old['strictMcpConfig'] is True,
            'tools': old['tools'] == {'type': 'preset', 'preset': 'claude_code'} and 'tools' not in now,
            # Claude has these two only when they are named.
            'allowedTools': now['allowedTools'].split(',') == ['Glob', 'Grep', 'mcp__dmk', 'mcp__drive']
            and old['allowedTools'][:2] == ['Glob', 'Grep'],
            'disallowedTools': now['disallowedTools'].split(',') == old['disallowedTools'],
            'permissionMode': now['permission-mode'] == old['permissionMode'] == 'bypassPermissions',
            'allowDangerouslySkipPermissions': old['allowDangerouslySkipPermissions'] is True,  # the mode above, in the SDK
            'permissionPrompts': old['permissionPrompts'] == 'none' and not any(a.startswith('--permission-prompt-tool') for a in argv),
            # The old one runs Claude's own goal loop without check-ins; here the
            # core holds the goal and gives each continuation.
            'env': set(old['env']) == {'HOME', 'CLAUDE_CODE_GOAL_CHECKIN_MINUTES'},
            # The blocking waits are capped in both, by hooks before and after each tool.
            'hooks': set(old['hooks']) <= set(record['hooks']),
            'mcpServers': servers == {'daimon', 'dmk', 'drive'},
        }
        assert set(old) == set(same), f'not compared: {set(old) ^ set(same)}'
        assert all(same.values()), ([k for k, v in same.items() if not v], argv, old)
        assert '--include-partial-messages' in argv, argv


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
        assert x.texts('quota ran out while I was working on this'), 'no notice of the message'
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


class Heard(In, Topic):
    """A topic whose voice messages are written down."""


# (moment, where the turn at work was asked, where each message is written).
# `s`: a Telegram voice message that takes two seconds to write down; `/`: a
# text of the app that begins with a slash and is no command.
BY_TURNS = [('one opens', None, 'ATA'), ('one opens', None, 'TA'), ('none runs', None, 'ATT'), ('none runs', None, 'ATA'),
            ('none runs', None, 'T/T'), ('none runs', None, 'sAT'), ('one runs', 'T', 'ATA'), ('one runs', 'A', 'ATT'),
            ('one runs', 'A', 'TA'), ('one runs', 'A', 'T/'), ('one runs', 'A', 'sA'), ('one ends', 'T', 'ATA'), ('one ends', 'A', 'TA')]


def by_turns(route):
    wrong = []
    for opens in (True, False):
        cases = [c for c in BY_TURNS if (c[0] == 'one opens') is opens]
        # A session opens once: a topic for each of those cases.
        for some in ([c] for c in cases) if opens else [cases]:
            with topic(route, rig=Heard) as x:
                if not opens:
                    x.say('Good morning')
                    wait('the first answer', lambda: settled(x, 'Good morning'))
                for n, case in enumerate(some):
                    if got := written_by_turns(x, route != 'acp-antigravity', f'c{n}', *case):
                        wrong.append((case, got))
    assert not wrong, '\n'.join(map(str, wrong))


def write(x, place, name, text):
    """One message of the person: `T` in Telegram, `A` in the app, `s` and `/`
    as in BY_TURNS. The id of the one in Telegram."""
    if place == 's':
        return x.send(name, f'{text}|2'.encode())
    if place == 'T':
        return x.say(text)
    x.flag('admit', x.key, 'old', 'web', 'human', f'web:{name}', json.dumps({
        'client_id': name, 'text': f'/readme {text}' if place == '/' else text, 'author': '100',
        'return': {'surface': 'web', 'conversation': x.key, 'message': name}}))
    return None


def original(x, name):
    return next((o for o in x.observe()['originals'] if name in o['text']), None)


def waits(x, name, message, seen=False):
    """Whether it is queued, and Telegram shows no more than that. `seen`: it
    shows it; after many messages in a minute it may be left out (#1776)."""
    o = original(x, name)
    return o and o['phase']['phase'] == 'queued' and (message is None or shown(x, message) in (['👀'], *([] if seen else [[]])))


QUOTED = re.compile(r'^ *>.*$', re.M)


def in_two_queues(messages, at_work):
    """The order they are read in: `messages`, (name, place) as written, and
    the place where the turn at work answers, or None."""
    read, left = [], list(messages)
    while left:
        at_work = at_work or left[0][1]
        read += [name for name, place in left if place == at_work]
        left, at_work = [m for m in left if m[1] != at_work], None
    return read


def written_by_turns(x, steers, tag, moment, lead, places):
    """What was not as it should; nothing when all was."""
    if lead:
        slow = 6000 if moment == 'one runs' else 1000
        write(x, lead, f'{tag}lead', f'{tag}lead [fixture:slow={slow}]')
        wait('the turn at work', lambda: given(x, f'{tag}lead'))
        time.sleep(0.75 if moment == 'one ends' else 0)
    if moment == 'none runs':
        x.entry.kill()
        x.entry.wait(10)
    names = [f'{tag}n{n}' for n in range(len(places))]
    # Long enough for the ones after it to find its turn at work.
    ids = [write(x, place, name, f'{name} is ready [fixture:slow=1500]') for name, place in zip(names, places, strict=True)]
    if moment == 'none runs':
        x.start()
    messages = [(name, 'T' if place in 'Ts' else 'A') for name, place in zip(names, places, strict=True)]
    if moment == 'one runs':
        joins = [name for name, place in messages if steers and place == lead]
        wait('those of its place in the turn', lambda: all(given(x, name) for name in joins))
        others = [(name, i) for name, i in zip(names, ids, strict=True) if name not in joins]
        wait('the others queued', lambda: all(waits(x, *o) for o in others), 4)
        assert not settled(x, f'{tag}lead'), 'the turn at work ended before: this shows nothing'
    wait('all answered', lambda: all(settled(x, name) for name in names), 40)

    # What was written in the app is in Telegram once, under its client. Each
    # message, the one at work too, is answered there once: one reply may answer
    # several, and quotes what it was told of the others.
    sent = [*([(f'{tag}lead', lead)] if lead else []), *messages]

    def counted():
        posts = x.texts('')
        # What the fixture adds to the prompt goes on in its last line, which may be a quoted one.
        replies = [QUOTED.sub('', t.replace(' (I remember ', '\n(I remember ').replace(' Also incorporated: ', '\nAlso incorporated: '))
                   for t in posts if t.startswith('Reply:')]
        return {name: (sum(name in t for t in replies), sum(t.startswith('DaimonApp\n') and name in t for t in posts)) for name, _ in sent}

    # An answer of the app is in the app alone where its turn ended with no word
    # of its harness on a message sent into it (`Turn::took_unsaid`): it says so.
    seen = x.observe()
    unsaid = {name for name, place in sent if place == 'A' and any(
        d['kind'] == 'answer' and d['destination']['surface'] == 'web' and d.get('speaks_to') == 'unknown' and o['id'] in d['covers']
        for o in seen['originals'] if name in o['text'] for d in seen['deliveries'])}
    # Each copy is one more post, and a chat takes only so many a minute.
    wait('the answers in Telegram', lambda: all(answers or name in unsaid for name, (answers, _) in counted().items()), 90)
    whole = '\n'.join(history(x))
    text = QUOTED.sub('', whole)
    order, times = sorted(names, key=text.find), [text.count(n) for n in names]
    told = [whole.count(n) - text.count(n) for n in names]
    shown, once = counted(), {name: (int(name not in unsaid), int(place == 'A')) for name, place in sent}
    # One that ends takes the first of them, or none any more.
    allowed = [names] if not steers else [in_two_queues(messages, lead), *([in_two_queues(messages, None)] if moment == 'one ends' else [])]
    # Each is told once to the one before it that was read after it.
    passed = [int(any(order.index(e) > order.index(n) for e in names[:i])) for i, n in enumerate(names)]
    if order not in allowed or (times, told, shown) != ([1] * len(names), passed, once):
        return {'read in the order': order, 'expected': allowed, 'times': times, 'told to one that waited': told,
                'answers and copies in Telegram': shown, 'to be': once}
    return None


def stopped_past_one_that_waits(route):
    def by_the_app(name, item):
        x.flag('admit', x.key, 'old', 'web', 'control', f'web:{name}:control', json.dumps({**item, 'client_id': name, 'author': '100'}))
    # In words the app interrupts the turn alone; the others stop the conversation.
    ways = {'/stop in Telegram': lambda name: x.say('/stop', control={'command': '/stop', 'args': ''}),
            'words in Telegram': lambda name: x.say('pará', kind='control', control={'stop_phrase': True}),
            '/stop in the app': lambda name: by_the_app(name, {'op': 'stop'}),
            'words in the app': lambda name: by_the_app(name, {'op': 'interrupt', 'asked_at': int(time.time() * 1000)})}
    with topic(route) as x:
        x.say('Good morning')
        wait('the first answer', lambda: settled(x, 'Good morning'))

        def stopped():
            return x.observe()['conversations'][0]['stopped']
        for n, (lead, (way, stop)) in enumerate((lead, w) for lead in 'AT' for w in ways.items()):
            work, waiting, case = f'work{n}x', f'waiting{n}x', f'{way}, at work for {lead}'
            write(x, lead, work, f'{work} [fixture:slow=60000]')
            wait(f'{case}: the turn at work', lambda: given(x, work))
            message = write(x, 'A' if lead == 'T' else 'T', waiting, f'{waiting} is ready')
            wait(f'{case}: the other one waits', lambda: waits(x, waiting, message, seen=n == 0))
            turn = next(t for t in x.observe()['turns'] if t['state'] == 'running')
            stop(f'stop{n}')
            result = wait(f'{case}: the turn ends', lambda: next(t for t in x.observe()['turns'] if t['id'] == turn['id'])['result'], 15)
            assert result['result'] == 'interrupted', f'{case}: {result}'
            if way != 'words in the app':
                wait(f'{case}: nothing more runs', stopped)
                time.sleep(1)
                assert not given(x, waiting), f'{case}: it ran in a stopped conversation'
                x.say('/resume', control={'command': '/resume', 'args': ''})
            wait(f'{case}: the one that waited is answered', lambda: settled(x, waiting), 40)
            assert (given(x, work), given(x, waiting)) == (1, 1), case
        assert not given(x, 'pará'), 'an order to stop was given to the model'


def failed_before_reading(route, how, runs):
    with topic(route) as x:
        x.say('Good morning')
        wait('the first answer', lambda: x.texts('Good morning'))
        x.say(f'Paint the hull [fixture:{"quota_once,slow=2500" if how == "quota" else "slow=60000"}]')
        at_work(x, 'Paint the hull')
        harness = []
        if how == 'dies':
            # It reads nothing from here on, and its worker goes on.
            workers = own_processes.find(x.root, name='daimon-[a-z-]*-adapter')
            harness = [p for p in of_the_harness(x) if p not in workers]
            for pid in harness:
                os.kill(pid, signal.SIGSTOP)
        correction = x.say('In blue, please')

        def original():
            return next((o for o in x.observe()['originals'] if 'In blue' in o['text']), None)
        wait('the correction received', original)
        if how == 'dies':
            time.sleep(1)
            for pid in harness:
                with contextlib.suppress(ProcessLookupError):
                    os.kill(pid, signal.SIGKILL)
        early = set()

        def over():
            stages = shown(x, correction)
            if not given(x, 'In blue'):
                early.update(stages)
            return original()['outcome'] in ('settled', 'uncertain')
        wait('its outcome', over, 60)
        time.sleep(2)
        if how == 'quota' and not runs:
            # The message whose turn was refused is given again: it is told of
            # the correction, and that nobody knows whether that was read.
            told = re.compile(r'Paint the hull.*\[it is not known whether this one was read\]\n *> In blue, please', re.S)
            wait('the first message again, told of it', lambda: any(told.search(t) for t in history(x)), 40)
        whole = '\n'.join(history(x))
        got = {'outcome': original()['outcome'], 'read': QUOTED.sub('', whole).count('In blue'),
               'answers': sum(t.startswith('Reply') and 'In blue' in QUOTED.sub('', t) for t in x.texts('In blue')),
               'told unsure': sum('cannot confirm' in t for t in x.texts('In blue')),
               'shown before it was read': sorted(early & {'✍', '👌'})}
        expected = ('settled', 1, 1, 0, []) if runs else ('uncertain', 0, 0, 1, [])
        assert tuple(got.values()) == expected and not x.texts('background report'), (
            got, original()['attempts'], [m.get('text') for m in x.bot.sent][1:])


if __name__ == '__main__':
    run([('G Claude: /goal sets, shows, pauses, resumes and clears the goal', lambda: goals('claude-agent-sdk')),
         ('G Codex: /goal sets, shows, pauses, resumes and clears the goal', lambda: goals('codex')),
         ('G Antigravity: /goal sets, shows, pauses, resumes and clears the goal', lambda: goals('acp-antigravity')),
         ('G Muse: /goal sets, shows, pauses, resumes and clears the goal', lambda: goals('acp-muse')),
         ('G Claude: its session and the owner are told the same goal, whoever set it', lambda: goal_reported('claude-agent-sdk')),
         ('G Codex: its session, the owner and the native thread have the same goal, whoever set it', lambda: goal_reported('codex')),
         ('L Antigravity: a goal gets one turn after each completed one, until the brake or its end', lambda: goal_loop('acp-antigravity')),
         ('L Muse: a goal gets one turn after each completed one, until the brake or its end', lambda: goal_loop('acp-muse')),
         ('N Claude: a turn the entry died in is collected once at the next start', lambda: cut_by_a_crash('claude-agent-sdk')),
         ('N Codex: a turn the entry died in is collected once at the next start', lambda: cut_by_a_crash('codex')),
         ('N Antigravity: a turn the entry died in is collected once at the next start', lambda: cut_by_a_crash('acp-antigravity')),
         ('N Muse: a turn the entry died in is collected once at the next start', lambda: cut_by_a_crash('acp-muse')),
         ('N Antigravity SDK: a turn the entry died in is collected once at the next start', lambda: cut_by_a_crash('agy-sdk')),
         ('N Codex: two processes left behind with the entry dead are told in one notice',
          lambda: cut_behind_a_dead_entry('codex', 'leaves=600', before='leaves=601,')),
         *((f'N {name}: {what} that a turn left behind with the entry dead is told once as lost, to the person and to the session',
            lambda route=route, behind=behind: cut_behind_a_dead_entry(route, behind)) for name, route, what, behind in (
                ('Claude', 'claude-agent-sdk', 'a task', 'background=600000'), ('Codex', 'codex', 'a terminal', 'background=600000'),
                ('Codex', 'codex', 'a process', 'leaves=600'),
                ('Antigravity', 'acp-antigravity', 'a process', 'leaves=600'),
                ('Muse', 'acp-muse', 'a process', 'leaves=600'), ('Antigravity SDK', 'agy-sdk', 'a task', 'background=600000'))),
         ('K Claude: a turn cut with its harness is told as unfinished, not given again, and the goal goes on', lambda: cut_with_its_harness('claude-agent-sdk')),
         ('K Codex: a turn cut with its harness is told as unfinished, not given again, and the goal goes on', lambda: cut_with_its_harness('codex')),
         ('K Antigravity: a turn cut with its harness is told as unfinished, not given again, and the goal goes on', lambda: cut_with_its_harness('acp-antigravity')),
         ('K Antigravity SDK: a turn cut with its harness is told as unfinished, not given again, and the goal goes on', lambda: cut_with_its_harness('agy-sdk')),
         ('K Muse: a turn cut with its harness is told as unfinished, not given again, and the goal goes on', lambda: cut_with_its_harness('acp-muse')),
         ('K Claude: a goal goes on once after a cut step, told of it, and two cuts in a row stop it', lambda: step_cut_with_its_harness('claude-agent-sdk')),
         ('K Codex: a goal goes on once after a cut step, told of it, and two cuts in a row stop it', lambda: step_cut_with_its_harness('codex')),
         ('K Antigravity: a goal goes on once after a cut step, told of it, and two cuts in a row stop it', lambda: step_cut_with_its_harness('acp-antigravity')),
         ('K Antigravity SDK: a goal goes on once after a cut step, told of it, and two cuts in a row stop it', lambda: step_cut_with_its_harness('agy-sdk')),
         ('K Muse: a goal goes on once after a cut step, told of it, and two cuts in a row stop it', lambda: step_cut_with_its_harness('acp-muse')),
         ('N Muse: past its threshold a session goes on in a new one with the checkpoint and the goal, also after a restart', lean_seed),
         ('C Claude: its session asks another conversation and rules its own goal', lambda: controller('claude-agent-sdk')),
         ('C Codex: its session asks another conversation and rules its own goal', lambda: controller('codex')),
         ('C Antigravity: its session asks another conversation and rules its own goal', lambda: controller('acp-antigravity')),
         ('C Muse: its session asks another conversation and rules its own goal', lambda: controller('acp-muse')),
         ('M Claude: every session of the topic has the servers of its list', lambda: servers('claude-agent-sdk')),
         ('M Codex: every session of the topic has the servers of its list', lambda: servers('codex')),
         ('M Claude: a server the old engine gave and the entry lacks holds the move', lambda: moved_servers('claude-agent-sdk')),
         ('M Codex: a server the old engine gave and the entry lacks holds the move', lambda: moved_servers('codex')),
         ("X Codex: its session reads the tribe's inbox and answers as the body it has the grant of, and as no other", tribe_mail),
         ('Y Claude: while its Matrix body is not verified it goes on, signs nothing and says so, and comes back by itself', lambda: body_unverified('claude-agent-sdk')),
         ('Y Codex: while its Matrix body is not verified it goes on, signs nothing and says so, and comes back by itself', lambda: body_unverified('codex')),
         ('Y Antigravity: while its Matrix body is not verified it goes on, signs nothing and says so, and comes back by itself', lambda: body_unverified('acp-antigravity')),
         ('Y Antigravity SDK: while its Matrix body is not verified it goes on, signs nothing and says so, and comes back by itself', lambda: body_unverified('agy-sdk')),
         ('Y Muse: while its Matrix body is not verified it goes on, signs nothing and says so, and comes back by itself', lambda: body_unverified('acp-muse')),
         ('Y Codex: a memory writer its own configuration defines too signs nothing either while the body is not verified',
          lambda: body_unverified('codex', defined_too=True)),
         ('H Codex: a topic gets its own Home grant, another gets none', home_grants),
         ("I Codex: the being's own text comes once, from its home or from the entry", codex_gives_it),
         ("P Claude: the pool's seat is the only way to pay, across a restart", seat),
         ("P Claude: a call of an owner's component is served by its pool, and the topic keeps its seat", owner_call),
         ('P Claude: a body with no login is lent a seat of its pool, and the topic keeps its own', lent_seat),
         ('P Claude: the login of an idle seat of its pool is renewed, and the topic keeps its own', idle_logins),
         ("P Claude through the seat proxy: a person's turn counts as theirs and what comes by itself does not", whose_turn),
         ('P Claude through the seat proxy: with no quota the person is told once, and the message is answered once', far_without_quota),
         ('P Claude through the seat proxy: ... also when the entry is started again before it is sent again', lambda: far_without_quota(again=True)),
         ("P Claude through the seat proxy: with the proxy's own cap used up the person is told once, until midnight", far_over_the_cap),
         ('P Claude through the seat proxy: with a broken socket the message is kept, and answered once', far_broken_socket),
         ('P Claude through the seat proxy: with one that hangs the message is kept, and answered once', far_proxy_hangs),
         ('P Claude through the seat proxy: started again between turns, it serves the same session', far_proxy_again),
         *((f'P {name} through a router: what pays is what it named for the last message, or unknown', lambda r=r: what_pays(r)) for name, r in CLAUDES),
         *((f'P {name} through a router: a message that joins a turn says what pays too', lambda r=r: what_pays_joined(r)) for name, r in CLAUDES),
         *((f'P {name} through a router: a step of a goal given at the Stop hook says what pays too', lambda r=r: what_pays_at_the_hook(r)) for name, r in CLAUDES),
         *((f'P {name} through the seat proxy alone: nothing is said of what pays', lambda r=r: what_pays_plain(r)) for name, r in CLAUDES),
         ('T Claude: a server that does not connect is told to the model each turn and shown in /status', lambda: server_down('claude-agent-sdk')),
         ('T Claude: a server slower than a new Claude waits is had by the same process', server_slow),
         ('Q Claude: the subagents a quota cut stopped are named in the next prompt', stopped_by_quota),
         ('V Claude: another version than the qualified one is one alert, and shows in /status and health', another_version),
         ('S Claude: /status tells the context used, the models and the commands', offered),
         *((f'R {name}: a held request waits for its file and is sent once', lambda r=r: held(r)) for name, r in ROUTES),
         *((f'B {name}: the owner binds the earlier session again', lambda r=r: bound_again(r)) for name, r in ROUTES),
         ('A Claude: it finds what the person said on another harness before, with author and date', lambda: said_before('claude-agent-sdk', 'agy-sdk')),
         ('A Codex: it finds what the person said on another harness before, with author and date', lambda: said_before('codex', 'claude-agent-sdk')),
         ('A Antigravity: it finds what the person said on another harness before, with author and date', lambda: said_before('acp-antigravity', 'claude-agent-sdk')),
         ('A Antigravity SDK: it finds what the person said on another harness before, with author and date', lambda: said_before('agy-sdk', 'claude-agent-sdk')),
         ('A Muse: it finds what the person said on another harness before, with author and date', lambda: said_before('acp-muse', 'codex')),
         ('A Claude: what the person wrote before a move is found in their private chat, and not in a group', lambda: said_before_the_move('claude-agent-sdk')),
         ('W Claude: its process has what the old engine gave it, in one worker', as_the_old_claude),
         ('W Antigravity: its agent has what the old engine gave it, in one worker',
          lambda: as_the_old_worker('acp-antigravity', ['model=gemini-4-carbon', 'effort=high'], agy_given)),
         ('W Antigravity: a turn has the tools of its list and the model chosen, and with another model nothing is given to it',
          lambda: chosen_only('acp-antigravity', agy_asked)),
         ('W Antigravity SDK: its harness has what the old engine gave it, in one worker',
          lambda: as_the_old_worker('agy-sdk', ['model=gemini-4-carbon', 'effort=high'], agy_sdk_given, plugins=True)),
         ('W Muse: its agent has what the old engine gave it, in one worker', lambda: as_the_old_worker('acp-muse', [], muse_given)),
         ('E Claude: what a message with a file replies to is told, and which file or part of a text is quoted',
          lambda: quotes('claude-agent-sdk')),
         ('E Codex: what a message with a file replies to is told, and which file or part of a text is quoted',
          lambda: quotes('codex')),
         ('E Antigravity: what a message with a file replies to is told, and which file or part of a text is quoted',
          lambda: quotes('acp-antigravity')),
         ('E Muse: what a message with a file replies to is told, and which file or part of a text is quoted',
          lambda: quotes('acp-muse')),
         ('O Claude: a question is answered once, and so is the turn the entry died in', lambda: answered_once('claude-agent-sdk')),
         ('O Codex: a question is answered once, and so is the turn the entry died in', lambda: answered_once('codex')),
         ('O Antigravity: a question is answered once, and so is the turn the entry died in', lambda: answered_once('acp-antigravity')),
         ('O Antigravity SDK: a question is answered once, and so is the turn the entry died in', lambda: answered_once('agy-sdk')),
         ('O Muse: a question is answered once, and so is the turn the entry died in', lambda: answered_once('acp-muse')),
         ('U Claude: what a person writes in the app and in Telegram by turns is read once, in the order of its two queues', lambda: by_turns('claude-agent-sdk')),
         ('U Codex: what a person writes in the app and in Telegram by turns is read once, in the order of its two queues', lambda: by_turns('codex')),
         ('U Antigravity: what a person writes in the app and in Telegram by turns is read once, in the order of its two queues', lambda: by_turns('acp-antigravity')),
         ('U Antigravity SDK: what a person writes in the app and in Telegram by turns is read once, in the order of its two queues', lambda: by_turns('agy-sdk')),
         ('I Claude: a Stop from Telegram or the app reaches the turn at once past a message that waits', lambda: stopped_past_one_that_waits('claude-agent-sdk')),
         ('I Codex: a Stop from Telegram or the app reaches the turn at once past a message that waits', lambda: stopped_past_one_that_waits('codex')),
         ('I Antigravity: a Stop from Telegram or the app reaches the turn at once past a message that waits', lambda: stopped_past_one_that_waits('acp-antigravity')),
         ('I Antigravity SDK: a Stop from Telegram or the app reaches the turn at once past a message that waits', lambda: stopped_past_one_that_waits('agy-sdk')),
         ('J Claude: a correction refused with its turn for quota is told once, and not given again by itself',
          lambda: failed_before_reading('claude-agent-sdk', 'quota', runs=False)),
         ('J Claude: a correction its harness died before reading is uncertain: told once, and not given again by itself',
          lambda: failed_before_reading('claude-agent-sdk', 'dies', runs=False)),
         ('J Codex: a correction runs once after the quota ended its turn unread',
          lambda: failed_before_reading('codex', 'quota', runs=True)),
         ('J Codex: a correction its harness died before reading is uncertain: told once, and not given again by itself',
          lambda: failed_before_reading('codex', 'dies', runs=False)),
         ('J Antigravity: a correction runs once after the quota ended its turn unread',
          lambda: failed_before_reading('acp-antigravity', 'quota', runs=True)),
         ('J Antigravity: a correction runs once after its harness died before reading it',
          lambda: failed_before_reading('acp-antigravity', 'dies', runs=True)),
         ('J Antigravity SDK: a correction refused with its turn for quota is told once, and not given again by itself',
          lambda: failed_before_reading('agy-sdk', 'quota', runs=False)),
         ('J Antigravity SDK: a correction its harness died before reading is uncertain: told once, and not given again by itself',
          lambda: failed_before_reading('agy-sdk', 'dies', runs=False)),
         *[(f'Z {name}: everything is paused during a turn: the person is answered, and that turn is done once at the end',
            lambda route=route: paused(route)) for name, route in [*ROUTES, ('Antigravity SDK', 'agy-sdk')]],
         ('F a failure streak is told once to the person, and its end', told_of_failures)])
