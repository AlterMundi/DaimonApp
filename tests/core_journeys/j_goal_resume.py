#!/usr/bin/env python3
"""The core resumes an active goal after its entry restarts: no stop hook
outlives the process, and nobody has to write for the goal to go on. Through
the production entry and its Telegram relay, with the reference adapter and a
fake Bot API.

G1. a goal is active and its conversation idle (the stop hook had not asked
    yet) when the entry dies; after the restart a continuation turn runs, its
    text reaches the topic, and the goal's loop goes on to its end, with no
    Telegram message.
G2. a conversation its human stopped is not resumed by a restart.

usage: j_goal_resume.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import time

from harness import WAIT_SCALE, run
from j_files import Rig, wait

PROMPT = 'Continue working on the goal: Keep going'


def goal(x):
    goals = x.observe()['goals']
    return goals[0] if goals else None


def continuations(x):
    return [t for t in x.observe()['turns'] if t['continuation']]


def humans(x):
    return [o for o in x.observe()['originals'] if o['author']['kind'] == 'human']


# The reference fixture's goal steps run no tool: no back-off between them.
STEADY = {'wait_backoff_ms': 0}


def resumes_after_restart():
    with Rig(core=STEADY) as x:
        # The stop hook asks only after 6 s: the entry dies before it does.
        x.say('Go [fixture:goal=Keep going,finish_after=2,hook_delay=6000]')
        wait('the goal', lambda: (goal(x) or {}).get('status') == 'active')
        wait('the first turn', lambda: x.texts('said "Go"'))
        assert not continuations(x), continuations(x)
        x.restart()
        # The core's own continuation, then the harness's, to the goal's end.
        wait('the resumed turn', lambda: [t for t in continuations(x) if t['result']], 20)
        wait('the prompt the harness received', lambda: x.texts(PROMPT))
        wait('the goal completed by its loop', lambda: (goal(x) or {}).get('status') == 'complete', 20)
        assert len(humans(x)) == 1, f'a message was written: {humans(x)}'
        # The goal can read complete before the last step's words are
        # published: wait for them (bounded), then there are exactly two.
        wait('the second step published', lambda: len(x.texts('Continuing goal: Keep going')) >= 2, 10)
        steps = x.texts('Continuing goal: Keep going')
        assert len(steps) == 2, steps
        # Every continuation ran alone: no two at once, none after the end.
        turns = continuations(x)
        assert all(t['result'] for t in turns), turns
        assert len(turns) == 3, turns
        time.sleep(1 * WAIT_SCALE)
        assert len(continuations(x)) == 3, continuations(x)


def stopped_stays():
    with Rig() as x:
        x.say('Go [fixture:goal=Keep going,hook_delay=6000]')
        wait('the goal', lambda: (goal(x) or {}).get('status') == 'active')
        wait('the first turn', lambda: x.texts('said "Go"'))
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('the stop', lambda: x.texts('Stopped.'))
        x.restart()
        time.sleep(2 * WAIT_SCALE)
        assert not continuations(x), continuations(x)
        assert not x.texts(PROMPT)


if __name__ == '__main__':
    run([('G1 an active goal goes on after the entry restarts, with no message', resumes_after_restart),
         ('G2 a stopped conversation stays stopped across a restart', stopped_stays)])
