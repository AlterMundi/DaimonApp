#!/usr/bin/env python3
"""The human's /renew on the production entry: a renewal of the native
session asked from Telegram, through the engine flag's journal.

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
import pathlib
import tempfile

from harness import FakeBot, run
from j_direct import Node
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


def renew(node, args=''):
    node.say(f'/renew {args}'.strip(), control={'command': '/renew', 'args': args})


def human_renews():
    with entry() as x:
        x.say('Before the renewal')
        wait('the first answer', lambda: answered(x, 'Before the renewal'), 40)
        first = conv(x)
        assert first['revision'] == 1, first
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
        assert renewed['revision'] == 2 and renewed['harness'] == 'reference', renewed
        wait('the human is told', lambda: any(t.startswith('Session renewed') and t.endswith('Reason: the thread is stuck')
                                              for t in told(x, mark)), 40)
        x.say('/resume', control={'command': '/resume', 'args': ''})
        x.say('After the renewal')
        wait('the answer in the new session', lambda: answered(x, 'After the renewal'), 40)
        last = [t for t in x.observe()['turns'] if t['state'] == 'finished']
        assert last and last[-1]['session'] == renewed['session'], last[-1:]


if __name__ == '__main__':
    run([('R1-R3 the human renews the native session at rest, told when it cannot', human_renews)])
