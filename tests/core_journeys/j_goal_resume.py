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
G3. the operator pauses the goal for a finite time, with a reason: it goes on
    by itself at the end, with the entry restarted meanwhile, or when the
    operator says; asked again it is the same pause; and what the person did
    to the goal since is left as they left it.

usage: j_goal_resume.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import json
import subprocess
import time

from harness import WAIT_SCALE, run
from j_files import BIN, Rig, wait
from j_switch_harness import control_secret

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


def paused_by_the_operator():
    with Rig(core={**STEADY, 'automatic_limit': 999, 'human_goal_limit': 999}, control_secret=control_secret) as x:
        def ask(ident, *how, ok=True, of='goal-pause'):
            p = subprocess.run([str(BIN / 'daimon-entry'), of, str(x.root / 'entry.json'), *(['--id', ident] if ident else []), *how],
                               capture_output=True, text=True, timeout=60)
            assert (p.returncode == 0) == ok, (p.returncode, p.stdout, p.stderr)
            return json.loads(p.stdout) if ok else p.stdout + p.stderr

        def quiet():
            # One that the pause met before it was given is withdrawn, with no result.
            wait('the turn that ran ended', lambda: all(t['result'] or t['state'] == 'withdrawn' for t in x.observe()['turns']), 20)
            before = len(continuations(x))
            time.sleep(3 * WAIT_SCALE)
            return len(continuations(x)) == before
        # Steps that run a tool, a second apart: the loop brake stops a goal after
        # five that run none, under a second here, and then nothing is to pause.
        x.say('Go [fixture:goal=Keep going,tool_steps,step_delay=1000]')
        wait('the goal at work', lambda: len(continuations(x)) >= 2, 20)

        window = ('--reason', 'the disk is changed', '--for', '20')
        first = ask('m1', *window)
        assert (first['state'], first['until'] - first['paused_at']) == ('paused', 20000), first
        assert goal(x)['status'] == 'paused' and goal(x)['paused_by'] == {'kind': 'module', 'name': 'operator'}, goal(x)
        assert ask('m1', *window) == first
        assert 'another pause' in ask('m1', '--reason', 'the disk is changed', '--for', '30', ok=False)
        assert 'm1 is not over yet' in ask('m2', *window, ok=False)
        assert "pause m1 of the goal is not over" in ask(None, ok=False, of='rollback-check')
        assert quiet(), 'the paused goal went on'
        x.restart()
        assert goal(x)['status'] == 'paused' and ask('m1')['state'] == 'paused'
        before = len(continuations(x))
        wait('it goes on by itself', lambda: ask('m1')['state'] == 'restored', 40)
        assert ask('m1')['ended_at'] >= first['until'], ask('m1')
        wait('the goal at work again', lambda: len(continuations(x)) > before, 20)
        # What is told is published after the state that it tells.
        wait('the end is told', lambda: x.texts("The operator's pause is over"), 10)
        [told] = x.texts('The operator paused')
        assert 'the disk is changed' in told and len(x.texts("The operator's pause is over")) == 1, told

        ask('m2', '--reason', 'a look', '--for', '3000')
        assert ask('m2', '--restore')['state'] == 'restored' and goal(x)['status'] == 'active'
        assert ask('m2', '--restore')['state'] == 'restored' and len(x.texts("The operator's pause is over")) <= 2

        # The person decides meanwhile: theirs stays.
        ask('m3', '--reason', 'another look', '--for', '3000')
        for args, status in (('resume', 'active'), ('pause', 'paused')):
            x.say(f'/goal {args}', control={'command': '/goal', 'args': args})
            wait(f'/goal {args}', lambda: goal(x)['status'] == status)
        assert ask('m3', '--restore')['state'] == 'superseded'
        assert goal(x)['status'] == 'paused' and goal(x)['paused_by']['kind'] == 'human', goal(x)
        x.say('/goal resume', control={'command': '/goal', 'args': 'resume'})
        wait('active again', lambda: goal(x)['status'] == 'active')

        # A person's pause during the operator's is theirs, also without a
        # resume first and in a stopped conversation: the deadline lifts nothing.
        for ident, stopped in (('m5', False), ('m6', True)):
            due = ask(ident, '--reason', 'a short look', '--for', '8')['until']
            told = len(x.texts("The operator's pause is over"))
            if stopped:
                x.say('/stop', control={'command': '/stop', 'args': ''})
                wait('the stop', lambda: x.texts('Stopped.'))
            x.say('/goal pause', control={'command': '/goal', 'args': 'pause'})
            wait('the pause is theirs', lambda: goal(x)['paused_by']['kind'] == 'human')
            if stopped:
                x.say('/resume', control={'command': '/resume', 'args': ''})
                wait('the resume', lambda: not x.observe()['conversations'][0]['stopped'])
            wait('the deadline', lambda: time.time() * 1000 > due, 20)
            wait('it is superseded', lambda: ask(ident)['state'] == 'superseded', 10)
            assert goal(x)['status'] == 'paused' and quiet(), goal(x)
            assert len(x.texts("The operator's pause is over")) == told, 'told that it goes on'
            x.say('/goal resume', control={'command': '/goal', 'args': 'resume'})
            wait('active again', lambda: goal(x)['status'] == 'active')

        # A Stop alone is not lifted either, and what is told says so.
        ask('m7', '--reason', 'a short look', '--for', '5')
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('the stop', lambda: x.observe()['conversations'][0]['stopped'])
        wait('the deadline', lambda: x.texts('it goes on after /resume'), 20)
        assert quiet(), 'a stopped conversation works'
        x.say('/resume', control={'command': '/resume', 'args': ''})
        before = len(continuations(x))
        wait('it goes on once resumed', lambda: len(continuations(x)) > before, 20)
        x.say('/goal pause', control={'command': '/goal', 'args': 'pause'})
        wait('paused', lambda: goal(x)['status'] == 'paused')
        assert 'not going on' in ask('m4', *window, ok=False) and 'no pause m4' in ask('m4', ok=False)


if __name__ == '__main__':
    run([('G1 an active goal goes on after the entry restarts, with no message', resumes_after_restart),
         ('G2 a stopped conversation stays stopped across a restart', stopped_stays),
         ('G3 the operator pauses the goal for a time: it goes on by itself, and what the person decided since stays', paused_by_the_operator)])
