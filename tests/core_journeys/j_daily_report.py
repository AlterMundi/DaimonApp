#!/usr/bin/env python3
"""The one report of a being's day, as its memory brings it (owner socket,
module `daily_report`), through the production entry with the reference adapter
and a fake Bot API.

D1. one with nothing to judge is read in the topic and starts no turn.
D2. one that brings something to judge starts a turn, whose answer is read in
    the topic.
D3. the same day brought again, also after a restart, does nothing more.

usage: j_daily_report.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import json

from harness import run
from j_files import Rig, kept, wait


def bring(x, day, text, wake):
    key = f'daily_report:test-being:{day}'
    x.flag('admit', x.key, 'old', 'owner_socket', 'return', key,
           json.dumps({'module': 'daily_report', 'dedup': key, 'wake': wake, 'text': text}))


def shown(x):
    with x.bot.lock:
        return [m['text'] for m in x.bot.sent if m.get('text')]


def told():
    with Rig() as x:
        bring(x, 'd1', 'Today: two memories were written', False)
        wait('the notice', lambda: x.texts('two memories'))
        kept(x)
        assert x.observe()['turns'] == [], x.observe()['turns']
        x.restart()
        bring(x, 'd1', 'Today: two memories were written', False)
        x.say('Hello')  # taken after it: once this is answered, that one was read
        wait('the answer', lambda: x.texts('Hello'))
        assert len(x.texts('two memories')) == 1 and len(x.observe()['turns']) == 1, shown(x)


def judged():
    with Rig() as x:
        bring(x, 'd2', 'A skill of another being waits for you', True)
        wait('the answer', lambda: x.texts('A skill of another being'))
        kept(x)
        seen = x.observe()
        [turn] = seen['turns']
        [asked] = seen['originals']
        assert asked['author'] == {'kind': 'module', 'name': 'daily_report'} and turn['originals'] == [asked['id']], seen
        before = shown(x)
        x.restart()
        bring(x, 'd2', 'A skill of another being waits for you', True)
        x.say('Hello')
        wait('the next answer', lambda: x.texts('Hello'))
        assert len(x.observe()['turns']) == 2 and shown(x)[:len(before)] == before and len(x.texts('A skill of another')) == 1, shown(x)


if __name__ == '__main__':
    run([('D1 a day with nothing to judge is read in the topic, once, with no turn', told),
         ('D2 a day that brings something to judge is answered in the topic, once', judged)])
