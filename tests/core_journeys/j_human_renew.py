#!/usr/bin/env python3
"""The human's /renew on the production entry: a renewal of the native
session asked from Telegram, through the engine flag's journal.

R0. the first command of the conversation, before any message: renewed,
    and answered in the topic where it was typed (review of #1872, item 2);
R0b. another participant's /renew in the same topic is refused there and
    changes nothing (review of #1872, item 1);
R1. while a turn runs, /renew changes nothing and the human is told why;
R2. /renew later is answered as unavailable (postponing belongs to the
    automatic policy) and changes nothing;
R3. once the conversation is at rest, /renew REASON opens a new native
    session at a new revision, the human is told with the reason, and the
    next message is served there, never in the archived session.

usage: j_human_renew.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import contextlib
import json
import pathlib
import tempfile

from harness import FakeBot, run
from j_direct import Node, flag_cli
from j_files import CHAT, wait


@contextlib.contextmanager
def entry():
    tmp = tempfile.TemporaryDirectory(prefix='core-human-renew-')
    root, bot = pathlib.Path(tmp.name), FakeBot()
    node = None
    try:
        node = Node(root / 'alpha', bot, root / 'flag.sqlite', 8, 'Alpha')
        yield node
    finally:
        if node:
            node.close()
        bot.close()
        tmp.cleanup()


def conv(node):
    return next(c for c in node.observe()['conversations'] if c['id'] == node.key)


def told(node, start):
    return [m['text'] for m in node.bot.messages(CHAT, node.thread)][start:]


def answered(node, text):
    return any(o['text'] == text and o['phase']['phase'] == 'answered' for o in node.observe()['originals'])


def renew(node, args='', sender=100):
    if sender == 100:
        node.say(f'/renew {args}'.strip(), control={'command': '/renew', 'args': args})
        return
    node.n += 1
    n = node.thread * 1000 + node.n
    update = {'update_id': n, 'message': {'message_id': n, 'chat': {'id': CHAT}, 'message_thread_id': node.thread,
                                          'from': {'id': sender}, 'text': f'/renew {args}'.strip()},
              'x_control': {'command': '/renew', 'args': args}}
    flag_cli(node.flag_path, 'admit', node.key, 'old', 'telegram', 'human', f'tg:{n}', json.dumps(update))


def human_renews():
    with entry() as x:
        # R0: the very first item is the command; its reply is not lost.
        wait('a bound session', lambda: conv(x)['session'] is not None, 40)
        zero = conv(x)
        renew(x, 'first')
        wait('the first renewal', lambda: conv(x)['session'] != zero['session'], 40)
        wait('its reply in the topic', lambda: any(t.startswith('Session renewed') and t.endswith('Reason: first')
                                                   for t in told(x, 0)), 40)
        assert sum(t.startswith('Session renewed') for t in told(x, 0)) == 1, told(x, 0)
        # R0b: another participant cannot renew, nor be recorded as the human.
        mark = len(told(x, 0))
        before = conv(x)['session']
        renew(x, 'not mine', sender=999)
        wait('the refusal', lambda: any(t.startswith('Only the paired human') for t in told(x, mark)), 40)
        assert conv(x)['session'] == before and not any(t.startswith('Session renewed') for t in told(x, mark))
        x.say('Before the renewal')
        wait('the first answer', lambda: answered(x, 'Before the renewal'), 40)
        first = conv(x)
        assert first['revision'] == 2, first
        # R1: never beside a running turn; the human is told.
        x.say('Long work [fixture:hold]')
        wait('the running turn', lambda: any(t['state'] == 'running' for t in x.observe()['turns']), 40)
        mark = len(told(x, 0))
        renew(x, 'the thread is stuck')
        wait('told why not', lambda: any(t.startswith('Not renewed: a turn is running') for t in told(x, mark)), 40)
        assert conv(x)['session'] == first['session']
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('the stop confirmed', lambda: conv(x)['stop_state'] == 'stopped', 40)
        # R2: postponing is not offered here.
        mark = len(told(x, 0))
        renew(x, 'later')
        wait('later answered as unavailable', lambda: any('not available' in t for t in told(x, mark)), 40)
        assert conv(x)['session'] == first['session']
        # R3: at rest, it renews with the human's reason.
        mark = len(told(x, 0))
        renew(x, 'the thread is stuck')
        wait('the new session', lambda: conv(x)['session'] != first['session'], 40)
        renewed = conv(x)
        assert renewed['revision'] == 3 and renewed['harness'] == 'reference', renewed
        wait('the human is told', lambda: any(t.startswith('Session renewed') and t.endswith('Reason: the thread is stuck')
                                              for t in told(x, mark)), 40)
        x.say('/resume', control={'command': '/resume', 'args': ''})
        x.say('After the renewal')
        wait('the answer in the new session', lambda: answered(x, 'After the renewal'), 40)
        last = [t for t in x.observe()['turns'] if t['state'] == 'finished']
        assert last and last[-1]['session'] == renewed['session'], last[-1:]


if __name__ == '__main__':
    run([('R0-R3 the paired human renews the native session at rest, answered where asked', human_renews)])
