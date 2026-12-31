#!/usr/bin/env python3
"""A move, or a model or effort that a person chose, ends no harness that
still runs something, also what only its adapter knows of: over the production
entry and the real adapters, with their fixtures.

N1. A turn that Claude opened by itself: `cd` is refused and names it, its
    report comes, and `cd` works after it.
N2. A subagent that begins while Codex is asked what it runs holds `cd` too.
N3. A command in the background of Codex, of which the core has no list: the
    new effort waits for it, the person is told so, messages are served
    meanwhile, and what it brings is not lost.
N4. The same, and `cd`.
N5. A message that enters a turn that Claude opened by itself: one end is of
    both, and nothing is held after it (two Topics could neither start again
    nor cross to another release for a day).

usage: cuts_nothing.py <daimon-test-entry> <daimon-reference-adapter>
(the other binaries are taken from beside them)
"""
import json
import pathlib
import subprocess
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
from harness import run
from j_files import BIN, wait
from j_switch_harness import control_secret
from stop_own_turn import CLAUDE, REPORT, Topic


class Moves(Topic):
    def __init__(self, route):
        super().__init__(route, control_secret=control_secret)

    def held(self):
        """What the person was told that holds their choice."""
        with self.bot.lock:
            return [m['text'] for m in self.bot.sent if 'waits for this' in m.get('text', '')]


def cd(x, name):
    """Its code, and what it said."""
    there = x.root / name
    there.mkdir(exist_ok=True)
    done = subprocess.run([str(BIN / 'daimon-entry'), 'cd', str(x.root / 'entry.json'), str(there)],
                          capture_output=True, text=True, timeout=300)
    return done.returncode, done.stdout + done.stderr


def at(x):
    [c] = x.observe()['conversations']
    return pathlib.Path(c['workspace']).name


def refused(x, words):
    before = at(x)
    code, said = cd(x, 'there')
    assert code != 0 and words in said, (code, said)
    assert at(x) == before, 'moved all the same'


def goes(x):
    """The same `cd` once nothing runs, and a turn after it."""
    code, said = cd(x, 'there')
    assert code == 0 and at(x) == 'there', (code, said)
    x.say('And there')
    wait('the answer there', lambda: x.texts('And there'))


def own_turn(route):
    with Moves(route) as x:
        x.say(f'Go [fixture:background=600,wake_slow=5800,wake_text={REPORT}]')
        wait('the answer', lambda: x.texts('Go'))
        wait('the turn of its own', lambda: 'began' in x.own_turns())
        refused(x, 'by itself')
        wait('its report', lambda: x.texts(REPORT), 30)
        assert len(x.texts(REPORT)) == 1, x.told()
        time.sleep(1)
        goes(x)


def enters_its_own(route):
    with Moves(route) as x:
        x.say(f'Go [fixture:background=600,wake_slow=5000,wake_folds=1,wake_text={REPORT}]')
        wait('the answer', lambda: x.texts('Go'))
        wait('the turn of its own', lambda: 'began' in x.own_turns())
        x.say('Meanwhile')
        wait('the answer', lambda: x.texts('Read meanwhile'), 30)
        time.sleep(1)
        goes(x)


def begins_between():
    with Moves('codex') as x:
        x.say('Go')
        wait('the answer', lambda: x.texts('Go'))
        [state] = {p.parent for p in (x.root / 'entry').rglob('native-*.json')}
        (state / 'starts-between').touch()
        refused(x, 'subagent')
        assert not (state / 'starts-between').exists(), 'it was not asked'
        x.say('Meanwhile')
        wait('the answer', lambda: x.texts('Meanwhile'))


def efforts(x):
    found = [json.loads(p.read_text()) for p in (x.root / 'entry').rglob('native-*.json')]
    return [e for r in found for e in r.get('efforts', [])]


def terminal(move):
    with Moves('codex') as x:
        x.say(f'Go [fixture:background=25000,wake=turn,wake_text={REPORT}]')
        wait('the answer', lambda: x.texts('Go'))
        if move:
            refused(x, 'sleep 600')
        else:
            x.say('/effort high', control={'command': '/effort', 'args': 'high'})
        x.say('Meanwhile')
        wait('the answer', lambda: x.texts('Meanwhile'))
        assert 'high' not in efforts(x), efforts(x)
        assert not x.own_turns(), 'the background ended too early: this shows nothing'
        wait('what it brings', lambda: 'said' in x.own_turns(), 40)
        if move:
            time.sleep(1)
            return goes(x)
        assert len(x.held()) == 1 and 'sleep 600' in x.held()[0], x.told()
        for n in range(20):  # the worker is replaced a while after that
            x.say(f'After {n}.')
            wait('the answer', lambda n=n: x.texts(f'After {n}.'))
            if efforts(x)[-1] == 'high':
                return
            time.sleep(5)
        raise AssertionError(f'the effort never came: {efforts(x)}')


if __name__ == '__main__':
    run([
        *((f'N1 {r}: a turn of its own holds a move', lambda r=r: own_turn(r)) for r in CLAUDE),
        *((f'N5 {r}: nothing is held after a turn of its own that took in a message', lambda r=r: enters_its_own(r)) for r in CLAUDE),
        ('N2 codex: so does a subagent that begins meanwhile', begins_between),
        ('N3 codex: a new effort waits for a command that only the adapter knows', lambda: terminal(False)),
        ('N4 codex: a move is refused for it', lambda: terminal(True)),
    ])
