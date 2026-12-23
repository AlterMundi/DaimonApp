#!/usr/bin/env python3
"""A person's Stop reaches what the harness runs by itself, through the
production entry and the real adapters of the routes that serve topics (Claude
directly and by its Agent SDK, Codex) over their fixtures.

H1. Work that a turn left ended and woke Claude: its turn is stopped, also
    before its first word, and "Stopped" is said once it is over.
H2. A command left in the background goes on and "Stopped" names it; its end
    starts nothing before the person resumes.
H3. A subagent that goes on after its turn is stopped too.
H4. After such a Stop, the resume gives the goal back once.
H5. A harness that does not say what it runs is not "Stopped" before its
    worker ended.

usage: stop_own_turn.py <daimon-test-entry> <daimon-reference-adapter>
(the other binaries are taken from beside them)
"""
import pathlib
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
from harness import WAIT_SCALE, run
from j_files import BIN, CHAT, THREAD, Rig, wait
from j_goal_resume import continuations, goal
from routes import ROUTES, adapter_args

CLAUDE = ('claude-sdk', 'claude-agent-sdk')
REPORT = 'The build passed'


class Topic(Rig):
    def __init__(self, route, name='ws', **more):
        super().__init__(
            adapter={'program': str(BIN / ROUTES[route][0]), 'profile': ROUTES[route][1], 'args': adapter_args(route)},
            conversation={'id': f'{CHAT}:{THREAD}', 'name': 'Files', 'harness': route.split('-')[0]}, **more)

    def command(self, name):
        self.say(f'/{name}', control={'command': f'/{name}', 'args': ''})

    def told(self):
        with self.bot.lock:
            return [m.get('text', '') for m in self.bot.sent if 'topp' in m.get('text', '')]

    def stopped(self, timeout=15):
        """Said, once, and after nothing else runs."""
        self.command('stop')
        wait('the Stop confirmed', lambda: self.texts('Stopped'), timeout)
        return self.texts('Stopped')[0]

    def reported(self):
        return [d for d in self.observe()['deliveries'] if d.get('late') and REPORT in str(d)]

    def goes_on(self):
        """Resumed, it serves; nothing of what was stopped came."""
        self.command('resume')
        self.say('And now')
        wait('the next answer', lambda: self.texts('And now'))
        assert len(self.texts('Stopped')) == 1, self.told()


def own_turn(route, late):
    with Topic(route) as x:
        silent = 'wake_late=9000' if late else 'wake_slow=9000'
        x.say(f'Go [fixture:background=1000,{silent},wake_text={REPORT}]')
        wait('the answer', lambda: x.texts('Go'))
        time.sleep(2)
        at = time.time()
        said = x.stopped()
        assert time.time() - at < 6 * WAIT_SCALE and 'Nothing more runs' in said, x.told()
        assert any(t.startswith('Stopping: Claude is at work by itself') for t in x.told()), x.told()
        time.sleep(max(0, at + 11 - time.time()))  # it would have ended long ago
        assert not x.reported() and not x.texts(REPORT), x.told()
        x.goes_on()


def background(route):
    with Topic(route) as x:
        x.say(f'Go [fixture:background=5000,wake_slow=1500,wake_text={REPORT}]')
        wait('the answer', lambda: x.texts('Go'))
        said = x.stopped()
        work = 'sleep 600' if route == 'codex' else 'work (local_bash)'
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
        wait('the second Stop', lambda: len(x.texts('Stopped')) == 2)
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


if __name__ == '__main__':
    run([
        *((f'H1 {r}: a turn that ended work opened, {"silent" if s else "at work"}', lambda r=r, s=s: own_turn(r, s))
          for r in CLAUDE for s in (True, False)),
        *((f'H2 {r}: a command goes on, is named, and starts nothing', lambda r=r: background(r)) for r in (*CLAUDE, 'codex')),
        *((f'H3 {r}: a subagent', lambda r=r: subagent(r)) for r in (*CLAUDE, 'codex')),
        *((f'H4 {r}: the goal comes back once', lambda r=r: with_a_goal(r)) for r in (*CLAUDE, 'codex')),
        ('H5 codex: no word is not stopped', lambda: says_nothing('codex')),
    ])
