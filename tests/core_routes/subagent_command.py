#!/usr/bin/env python3
"""The end of a command that a subagent of Claude left in the background
(#1951), through the production entry and the real adapter over the fixture,
which says it as Claude Code 2.1.354 does.

B1. It ended before its subagent: one turn, the subagent's end.
B2. Its subagent ended first and waits for it: the turns are the subagent's,
    and a goal that waits is not woken in between. The person gets the report
    of each of its two ends (#1961).
B3. Its subagent failed before it ended, so nobody was told: the conversation
    is, once, by a short name, and without the wait for Claude to say it.
B4. A command of the conversation itself: its own turn, and no other.
B5. A Stop ends the subagent that waits and its command, and says so once.

usage: subagent_command.py <daimon-test-entry> <daimon-reference-adapter>
(the other binaries are taken from beside them)
"""
import time

from stop_own_turn import CLAUDE, REPORT, Topic, continuations, goal, run, wait

GRACE = 1500  # how long the core waits for the harness to tell its model

OVER = 'command-over'  # the fixture's word for the end of a subagent's command


def notices(x):
    return [o['text'] for o in x.observe()['originals'] if 'Your worker «' in o['text']]


def ends(route, work, turns, told):
    # By default it waits ten minutes: too long for what is told at once.
    with Topic(route, core={} if told else {'wait_background_grace_ms': GRACE}) as x:
        x.say(f'Go [fixture:{work},wake=turn,wake_text={REPORT}]')
        wait('the answer', lambda: x.texts('Go'))
        wait('the end of the work', lambda: x.own_turns().count('began') == turns, 20)
        if 'sub_command' in work:
            wait('the end of the command', lambda: OVER in x.own_turns())
        time.sleep(GRACE / 1000 + 4)
        assert x.own_turns().count('began') == turns, x.own_turns()
        assert len(notices(x)) == told, notices(x)
        assert len(x.texts(REPORT)) == turns and not x.observe()['conversations'][0]['kept_texts'], 'a report was kept'
        for text in notices(x):
            assert '«set -e… (local_bash)»' in text and 'exit code 0' in text and 'make all' not in text, text


def goal_waits(route):
    with Topic(route, core={'wait_backoff_ms': 0}) as x:
        x.say(f'Go [fixture:goal=Keep going,background=1500,task_type=local_agent,sub_command=6000,wake_text={REPORT}]')
        wait('the goal', lambda: (goal(x) or {}).get('status') == 'active')
        wait('the end of the command', lambda: OVER in x.own_turns(), 15)
        time.sleep(0.5)  # its subagent goes on a second later
        assert not continuations(x), 'the command woke the goal'
        assert x.observe()['conversations'][0]['goal_waiting'] and x.own_turns().count('began') == 1, x.own_turns()
        wait('the goal goes on', lambda: continuations(x), 15)
        assert x.own_turns().count('began') == 2, x.own_turns()


def stopped(route):
    with Topic(route, core={'wait_background_grace_ms': GRACE}) as x:
        x.say(f'Go [fixture:background=1000,task_type=local_agent,sub_command=60000,wake=turn,wake_text={REPORT}]')
        wait('the answer', lambda: x.texts('Go'))
        wait('the first end', lambda: 'began' in x.own_turns())
        time.sleep(1)
        assert 'Stopped' in x.stopped(), x.told()
        assert OVER in x.own_turns(), 'the command goes on'
        time.sleep(GRACE / 1000 + 2)
        assert x.own_turns().count('began') == 1 and len(x.confirmed()) == 1 and not x.found(), x.told()
        x.goes_on()


if __name__ == '__main__':
    agent = 'task_type=local_agent'
    run([
        *((f'B1 {r}: before its subagent', lambda r=r: ends(r, f'background=4000,{agent},sub_command=1500', 1, 0)) for r in CLAUDE),
        *((f'B2 {r}: after its subagent, which waits', lambda r=r: ends(r, f'background=1500,{agent},sub_command=4000', 2, 0)) for r in CLAUDE),
        *((f'B2 {r}: a goal that waits', lambda r=r: goal_waits(r)) for r in CLAUDE),
        *((f'B3 {r}: after its subagent, which failed', lambda r=r: ends(r, f'background=1500,{agent},sub_command=4000,sub_fails=1', 1, 1)) for r in CLAUDE),
        *((f'B4 {r}: of the conversation itself', lambda r=r: ends(r, 'background=1500', 1, 0)) for r in CLAUDE),
        *((f'B5 {r}: a Stop', lambda r=r: stopped(r)) for r in CLAUDE),
    ])
