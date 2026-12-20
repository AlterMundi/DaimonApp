#!/usr/bin/env python3
"""A harness that takes no message into a running turn (Antigravity over ACP)
still answers a person who writes while it works: the core ends the turn at
rest and runs the message next, led by the framing (contract 1.11). Through
the production entry and its Telegram relay, with the reference adapter under
the profile `rest` (no steer, a stop at rest) and a fake Bot API.

E1. a message written while a turn runs ends that turn at rest; the next turn
    runs at once with the message, led by the framing, exactly once; its
    answer reaches the topic; the turn it ended is interrupted, nothing more.
E2. a stopped conversation is not steered: the message waits for resume and
    is not framed.

usage: j_emulated_steer.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import pathlib
import time

from harness import WAIT_SCALE, run
from j_files import ADAPTER, Rig, wait

FRAMING = ('Este mensaje llegó durante un turno activo; el trabajo en curso no se interrumpió. '
           'Evaluálo y seguí según tus instrucciones previas y lo que te dice el mensaje.')
REST = {'adapter': {'program': str(pathlib.Path(ADAPTER).resolve()), 'profile': 'rest', 'args': []}}


def turns(x):
    return x.observe()['turns']


def humans(x):
    return [o for o in x.observe()['originals'] if o['author']['kind'] == 'human']


def outcome(x, text):
    found = [o['outcome'] for o in humans(x) if o['text'] == text]
    return found[0] if found else None


def steered():
    with Rig(**REST) as x:
        x.say('Build it [fixture:hold]')
        wait('the first turn', lambda: any(t['state'] == 'running' for t in turns(x)))
        x.say('And the docs?')
        wait('the framed answer', lambda: x.texts('And the docs?'))
        framed = x.texts(FRAMING)
        assert len(framed) == 1, framed
        assert 'And the docs?' in framed[0], framed
        wait('the message settled', lambda: outcome(x, 'And the docs?') == 'settled')
        assert outcome(x, 'Build it [fixture:hold]') == 'interrupted'
        ts = turns(x)
        assert len(ts) == 2, ts
        first, second = ts
        assert first['rest_requested'] and first['result']['result'] == 'interrupted', first
        assert not second['rest_requested'] and second['result']['result'] == 'completed', second
        # Once: nothing runs again, and nothing else reached the topic.
        time.sleep(1 * WAIT_SCALE)
        assert len(turns(x)) == 2, turns(x)
        assert len(x.texts(FRAMING)) == 1


def stopped():
    with Rig(**REST) as x:
        x.say('Build it [fixture:hold]')
        wait('the first turn', lambda: any(t['state'] == 'running' for t in turns(x)))
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('the stop', lambda: x.texts('Stopped.'))
        x.say('While stopped')
        time.sleep(1 * WAIT_SCALE)
        assert outcome(x, 'While stopped') == 'held', humans(x)
        assert not any(t['rest_requested'] for t in turns(x)), turns(x)
        x.say('/resume', control={'command': '/resume', 'args': ''})
        wait('the message after resume', lambda: x.texts('While stopped'))
        assert not x.texts(FRAMING), x.texts(FRAMING)


if __name__ == '__main__':
    run([('E1 a message during a turn ends it at rest and runs next, framed, once', steered),
         ('E2 a stopped conversation waits, unframed', stopped)])
