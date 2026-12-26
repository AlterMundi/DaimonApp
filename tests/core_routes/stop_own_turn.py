#!/usr/bin/env python3
"""A person's Stop reaches what the harness runs by itself, through the
production entry and the real adapters of the routes that serve topics (Claude
directly and by its Agent SDK, Codex, Antigravity over its SDK) over their
fixtures.

H1. Work that a turn left ended and woke Claude: its turn is stopped, also
    before its first word, and "Stopped" is said once it is over.
H2. A command left in the background goes on and "Stopped" names it; its end
    starts nothing before the person resumes.
H3. A subagent that goes on after its turn is stopped too.
H4. After such a Stop, the resume gives the goal back once.
H5. A harness that does not say what it runs is not "Stopped" before its
    worker ended, and a command that ends with it is named before that.
H6. A subagent that no interrupt reaches is ended with its worker.
H7. A turn that begins while Codex is asked what it runs is not missed.
H8. Work that wakes the harness at any moment of the minute after "Stopped" is
    found and ended: at once over, at work, or deaf to the interrupt.
H9. A new worker under a Stop confirms it anew, and says nothing twice.
H10. A turn waits for a command of its own, and is stopped there or ends: the
    report of what an earlier turn left in the background is given, not kept.

usage: stop_own_turn.py <daimon-test-entry> <daimon-reference-adapter>
(the other binaries are taken from beside them)
"""
import pathlib
import random
import sys
import time
from concurrent.futures import ThreadPoolExecutor

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
from harness import WAIT_SCALE, run
from j_files import BIN, CHAT, THREAD, Rig, wait
from j_goal_resume import continuations, goal
from routes import ALL_ROUTES as ROUTES
from routes import adapter_args

CLAUDE = ('claude-sdk', 'claude-agent-sdk')
SERVED = (*CLAUDE, 'codex', 'agy-sdk')
NAMES = {'codex': 'codex', 'agy-sdk': 'antigravity'}
REPORT = 'The build passed'


class Topic(Rig):
    def __init__(self, route, **more):
        super().__init__(
            adapter={'program': str(BIN / ROUTES[route][0]), 'profile': ROUTES[route][1], 'args': adapter_args(route, target=BIN)},
            conversation={'id': f'{CHAT}:{THREAD}', 'name': 'Files', 'harness': NAMES.get(route, 'claude')}, **more)

    def command(self, name):
        self.say(f'/{name}', control={'command': f'/{name}', 'args': ''})

    def told(self):
        with self.bot.lock:
            return [m.get('text', '') for m in self.bot.sent if 'topp' in m.get('text', '')]

    def confirmed(self):
        return [t for t in self.told() if t.startswith('Stopped')]

    def found(self):
        return [t for t in self.told() if t.startswith('After "Stopped"')]

    def stopped(self, timeout=15):
        """Said, once, and after nothing else runs."""
        self.command('stop')
        wait('the Stop confirmed', self.confirmed, timeout)
        return self.confirmed()[0]

    def own_turns(self):
        """What the turns that nobody gave did, as the fixture marks it."""
        return ' '.join(p.read_text() for p in (self.root / 'entry').rglob('own-turns')).split()

    def reported(self):
        return [d for d in self.observe()['deliveries'] if d.get('late') and REPORT in str(d)]

    def goes_on(self):
        """Resumed, it serves; nothing of what was stopped came."""
        self.command('resume')
        self.say('And now')
        wait('the next answer', lambda: self.texts('And now'))
        assert len(self.confirmed()) == 1, self.told()


def own_turn(route, late):
    with Topic(route) as x:
        silent = 'wake_late=9000' if late else 'wake_slow=9000'
        x.say(f'Go [fixture:background=1000,{silent},wake_text={REPORT}]')
        wait('the answer', lambda: x.texts('Go'))
        time.sleep(2)
        at = time.time()
        said = x.stopped()
        assert time.time() - at < 6 * WAIT_SCALE and 'Nothing more runs' in said, x.told()
        works = 'Antigravity is in a turn' if route == 'agy-sdk' else 'Claude is at work by itself'
        assert any(t.startswith(f'Stopping: {works}') for t in x.told()), x.told()
        time.sleep(max(0, at + 11 - time.time()))  # it would have ended long ago
        assert not x.reported() and not x.texts(REPORT), x.told()
        x.goes_on()


def background(route):
    with Topic(route) as x:
        x.say(f'Go [fixture:background=5000,wake_slow=1500,wake_text={REPORT}]')
        wait('the answer', lambda: x.texts('Go'))
        said = x.stopped()
        work = {'codex': 'sleep 600', 'agy-sdk': 'make work'}.get(route, 'work (local_bash)')
        assert f'still running in the background: {work}' in said and 'Nothing more' not in said, said
        time.sleep(8)
        assert not x.reported() and not x.texts(REPORT), x.told()
        x.goes_on()


def subagent(route):
    with Topic(route) as x:
        x.say(f'Go [fixture:background=60000,task_type=local_agent,wake_text={REPORT}]')
        wait('the answer', lambda: x.texts('Go'))
        said = x.stopped()
        assert 'Nothing more runs' in said, said
        assert list((x.root / 'entry').rglob('agent-interrupted')), 'the subagent goes on'
        x.goes_on()


def with_a_goal(route):
    with Topic(route, core={'wait_backoff_ms': 0}) as x:
        x.say(f'Go [fixture:goal=Keep going,tool_steps=300,background=2500,wake_late=8000,wake_text={REPORT}]')
        wait('the goal', lambda: (goal(x) or {}).get('status') == 'active')
        wait('the answer', lambda: x.texts('Go'))
        time.sleep(4)
        x.stopped()
        assert goal(x)['status'] == 'paused', goal(x)
        before = len(continuations(x))
        time.sleep(3)
        assert len(continuations(x)) == before, 'a step under a Stop'
        x.command('resume')
        wait('the goal goes on', lambda: len(continuations(x)) > before + 1)
        x.command('stop')
        wait('the second Stop', lambda: len(x.confirmed()) == 2)
        steps = [t for t in x.observe()['turns'] if t.get('result')]
        ends = sorted((t['started_at'], t['finished_at']) for t in steps)
        assert all(a[1] <= b[0] for a, b in zip(ends, ends[1:])), f'two turns at once: {ends}'


def says_nothing(route):
    with Topic(route) as x:
        x.say('Go')
        wait('the answer', lambda: x.texts('Go'))
        [state] = {p.parent for p in (x.root / 'entry').rglob('native-*.json')}
        (state / 'no-lists').touch()
        x.stopped(30)
        assert any(t.startswith('Not stopped yet: Codex does not say what it runs') for t in x.told()), x.told()
        (state / 'no-lists').unlink()
        x.goes_on()


def ends_with_its_worker(route, mute, how, told):
    with Topic(route) as x:
        if mute:
            state = x.root / 'entry' / 'adapter'
            wait('the adapter makes its directory', state.is_dir)
            (state / 'mute').touch()
        x.say(f'Go [fixture:background=60000,{how},wake_text={REPORT}]')
        wait('the answer', lambda: x.texts('Go'))
        said = x.stopped(30)
        assert said.startswith('Stopped. Nothing more runs'), said
        ending = [t for t in x.told() if t.startswith('Not stopped yet')]
        assert len(ending) == 1 and told in ending[0] and x.told().index(ending[0]) < x.told().index(said), x.told()
        time.sleep(7)
        assert len(x.told()) == len({*x.told()}) and len(x.confirmed()) == 1, 'it goes on by itself'
        x.goes_on()


def begins_between(route):
    with Topic(route) as x:
        x.say('Go')
        wait('the answer', lambda: x.texts('Go'))
        [state] = {p.parent for p in (x.root / 'entry').rglob('native-*.json')}
        (state / 'starts-between').touch()
        x.stopped()
        assert not (state / 'starts-between').exists() and (state / 'agent-interrupted').exists(), 'confirmed with a subagent at work'
        assert any(t.startswith('Stopping: ') for t in x.told()) and not x.found(), x.told()
        x.goes_on()


def wakes_later(route, how, after):
    kind = {'quick': '', 'at work': ',wake_slow=20000', 'deaf': ',wake_slow=20000,deaf=1'}[how]
    with Topic(route) as x:
        x.say(f'Go [fixture:background={int(after * 1000)},wake=turn,wake_text={REPORT}{kind}]')
        wait('the answer', lambda: x.texts('Go'))
        said = x.stopped()
        assert not x.own_turns() and 'still running in the background' in said, said
        wait('the wake', x.own_turns, after + 10)
        wait('what was found', x.found, 12)
        assert not x.texts(REPORT), 'an answer under a Stop'
        # The Agent SDK's bridge may end a deaf Claude first, before its worker.
        ended = 'with its worker' in x.found()[0]
        assert ended == (how == 'deaf') or how == 'deaf' and route == 'claude-agent-sdk', x.found()
        time.sleep(3)
        # A quick one may have said its report before the interrupt reached it.
        spoke = x.own_turns()[1:]
        assert not x.texts(REPORT) and spoke in ([], ['said'][:how == 'quick']), x.own_turns()
        x.command('resume')
        x.say('And now')
        wait('the next answer', lambda: x.texts('And now'))
        assert len(x.confirmed()) == len(x.found()) == 1, x.told()
        if not spoke:
            assert not x.texts(REPORT)
        elif route == 'codex':  # it does not say whose work it is: kept, and told once
            assert x.texts('was kept and not sent') and REPORT in str(x.observe()['conversations']), 'lost'
        else:
            assert len(x.texts(REPORT)) == 1, 'kept until the resume, and given once'


def new_worker(route):
    with Topic(route) as x:
        x.say('Go')
        wait('the answer', lambda: x.texts('Go'))
        x.stopped()
        told = x.told()
        x.restart()
        state = lambda: x.observe()['conversations'][0]['stop_state']  # noqa: E731
        end = time.time() + 6
        while time.time() < end:
            assert state() in ('stopping', 'stopped'), state()
            time.sleep(0.1)
        assert state() == 'stopped' and x.told() == told, x.told()
        x.goes_on()


def command_of_the_turn(route, stop):
    with Topic(route) as x:
        x.say(f'Go [fixture:background=15000,wake_text={REPORT}]')
        wait('the answer', lambda: x.texts('Go'))
        x.say(f'Wait for it [fixture:slow={60000 if stop else 1000},own_command]')
        if stop:
            wait('its turn', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
            time.sleep(1)
            assert 'still running in the background: work (local_bash)' in x.stopped(), x.told()
            x.goes_on()
        else:
            wait('its answer', lambda: x.texts('Wait for it'))
        assert not x.own_turns(), 'the background ended too early: this shows nothing'
        wait('its report', lambda: x.texts(REPORT) or x.texts('was kept and not sent'), 30)
        assert len(x.texts(REPORT)) == 1 and not x.texts('was kept and not sent'), 'the report was kept and not sent'


def at_any_moment():
    """Side by side: each waits for its own moment."""
    ones = [(r, how, round(random.uniform(4, 60), 2)) for r in (*CLAUDE, 'codex') for how in ('quick', 'at work', 'deaf')]
    ones += [('agy-sdk', how, round(random.uniform(4, 60), 2)) for how in ('quick', 'at work')]
    with ThreadPoolExecutor(len(ones)) as pool:
        ran = [(one, pool.submit(wakes_later, *one)) for one in ones]
    failed = [f'{one}: {f.exception()}' for one, f in ran if f.exception()]
    assert not failed, '; '.join(failed)


if __name__ == '__main__':
    run([
        *((f'H1 {r}: a turn that ended work opened, {"silent" if s else "at work"}', lambda r=r, s=s: own_turn(r, s))
          for r in (*CLAUDE, 'agy-sdk') for s in (True, False)),
        *((f'H2 {r}: a command goes on, is named, and starts nothing', lambda r=r: background(r)) for r in SERVED),
        *((f'H3 {r}: a subagent', lambda r=r: subagent(r)) for r in SERVED),
        *((f'H4 {r}: the goal comes back once', lambda r=r: with_a_goal(r)) for r in SERVED),
        ('H5 codex: no word is not stopped', lambda: says_nothing('codex')),
        *((f'H5 {r}: a state it does not say, {k}', lambda r=r, k=k, t=t: ends_with_its_worker(r, True, f'task_type={k}', t))
          for r in CLAUDE for k, t in (('local_agent', 'Not stopped yet: Claude is at work by itself'),
                                       ('local_bash', 'with it what runs in its background: work (local_bash)'))),
        *((f'H6 {r}: a deaf subagent', lambda r=r: ends_with_its_worker(r, False, 'task_type=local_agent,deaf=1', 'subagent'))
          for r in (*CLAUDE, 'codex')),
        ('H7 codex: a turn begins meanwhile', lambda: begins_between('codex')),
        *((f'H9 {r}: a new worker', lambda r=r: new_worker(r)) for r in SERVED),
        *((f'H10 {r}: a command of the turn {"is stopped" if s else "ends"}, and a report comes', lambda r=r, s=s: command_of_the_turn(r, s))
          for r in CLAUDE for s in (True, False)),
        ('H8 a wake at any moment after the Stop, on each route', at_any_moment),
    ])
