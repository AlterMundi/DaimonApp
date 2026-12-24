#!/usr/bin/env python3
"""What a person does every day in a topic, through the production entry and
its Telegram relay, with the reference adapter and a fake Bot API. Each was
shown on the test entry only, or not at all (the capability catalog, #1919).

E1. a text, a reply, a voice message and a file sent while a turn runs reach
    that turn, each once, and are answered with it.
E2. on a harness that takes nothing into a running turn, the messages sent
    meanwhile go together, once, in one later turn.
E3. an ordinary video and a PDF are kept in the topic's folder and named to
    the session.
E4. a quota refusal tells the person why and when; the message goes by itself
    after the reset, once, with nobody writing.
E5. the entry dies: the next one serves at once, and what was written in
    between is answered once.
E6. two topics side by side, each with its own conversation, name, native
    session and folder, also after a restart.
E7. a Stop, a Resume, a goal and a renewal each leave a dated record that names
    who gave it.
E8. a session that does not start: the person is told once why, that what
    they write waits, and `/renew`, however many messages they send and although
    the entry restarts; once it starts, they are told so once, and each message
    is answered once.

usage: j_everyday.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import contextlib
import json
import pathlib
import re
import sqlite3
import subprocess
import time

import own_processes
from harness import WAIT_SCALE, run
from j_direct import pair
from j_files import ADAPTER, Rig, breakable, wait
from j_files_in import In, kept_bytes

# How long a topic may stay unserved once its entry is gone: the next one
# waits for no lease to lapse.
TAKEOVER_SECONDS = 10


def running(x):
    return [t for t in x.observe()['turns'] if t['state'] == 'running']


def humans(x):
    return [o for o in x.observe()['originals'] if o['author']['kind'] == 'human']


def settled(x, n):
    found = humans(x)
    return found if len(found) == n and all(o['outcome'] == 'settled' for o in found) else None


def natives(x):
    return [json.loads(p.read_text()) for p in (x.root / 'entry' / 'adapter').glob('native-*.json')]


def received(x, original):
    """How many times the harness was given an original."""
    return sum(h['original'] == original for r in natives(x) for h in r['history'])


def steered():
    with In() as x:
        x.say('Build it [fixture:slow=6000]')
        wait('the turn', lambda: running(x))
        x.say('Use the blue one')
        x.say('This one', reply_to_message={'message_id': 1, 'text': 'the blue or the red?'})
        x.send('v1', b'and make it small')
        x.send('d1', b'%PDF-1.7 plan', 'document', file={'file_name': 'plan.pdf', 'mime_type': 'application/pdf'},
               caption='as in this plan')
        found = wait('all answered', lambda: settled(x, 5), 40)
        first, *later = found
        assert sorted(o['kind']['kind'] for o in later) == ['file', 'quoted_reply', 'text', 'voice_transcript'], later
        [turn] = [t for t in x.observe()['turns'] if first['id'] in t['originals']]
        for o in later:
            assert [(a['via'], a['state']) for a in o['attempts']] == [('steer', 'incorporated')], o
            assert o['id'] in turn['originals'] and received(x, o['id']) == 1 and o['answers'] == 1, o
        assert len(x.observe()['turns']) == 1, x.observe()['turns']
        [answer] = wait('the answer', lambda: x.texts('Build it'))
        for said in ('Use the blue one', 'This one', 'and make it small', 'as in this plan'):
            assert said in answer, (said, answer)


def late_packet():
    adapter = {'program': str(pathlib.Path(ADAPTER).resolve()), 'profile': 'minimal', 'args': []}
    with Rig(adapter=adapter) as x:
        x.say('Build it [fixture:slow=3000]')
        wait('the turn', lambda: running(x))
        late = ['the first', 'the second', 'the third']
        for text in late:
            x.say(text)
        found = wait('all answered', lambda: settled(x, 4), 40)
        ids = {o['id'] for o in found[1:]}
        turns = x.observe()['turns']
        assert [set(t['originals']) for t in turns] == [{found[0]['id']}, ids], turns
        assert all(received(x, o['id']) == 1 and o['answers'] == 1 for o in found), found
        [answer] = wait('one answer to the three', lambda: x.texts(late[0]))
        assert all(text in answer for text in late), answer


def video_and_document():
    with In() as x:
        for file_id, kind, body, file in (
                ('v1', 'video', b'\0\0\0\x18ftypmp42 a walk', {'file_name': 'walk.mp4', 'mime_type': 'video/mp4', 'duration': 3}),
                ('d1', 'document', b'%PDF-1.7 a plan', {'file_name': 'plan.pdf', 'mime_type': 'application/pdf'})):
            name = file['file_name']
            x.send(file_id, body, kind, file=file, caption=f'See {name}')
            wait('the answer', lambda: x.texts(f'See {name}'))
            o = x.originals()[-1]
            assert (o['kind'], o['attachments'][0]['media_type']) == ({'kind': 'file'}, file['mime_type']), o
            assert kept_bytes(o) == body, o
        assert x.bot.downloads == ['v1', 'd1'], x.bot.downloads


def quota():
    with Rig() as x:
        x.say('Needs quota [fixture:quota_once]')
        [told] = wait('the notice', lambda: x.texts('Not started (quota limit)'))
        assert 'Your message is kept and is sent again at' in told, told
        [o] = humans(x)
        assert o['outcome'] == 'retained_unsent' and received(x, o['id']) == 0, o
        [answer] = wait('the answer, with nobody writing', lambda: x.texts('said "Needs quota'), 60)
        [o] = wait('settled', lambda: settled(x, 1))
        assert received(x, o['id']) == 1 and o['answers'] == 1, o
        time.sleep(1 * WAIT_SCALE)
        assert (x.texts('said "Needs quota'), x.texts('Not started')) == ([answer], [told])


def takeover():
    with Rig() as x:
        x.say('Hello')
        wait('the answer', lambda: x.texts('said "Hello"'))
        for how in ('kill', 'terminate'):
            getattr(x.entry, how)()
            x.entry.wait(20)
            x.say(f'After a {how}')
            began = time.time()
            x.start()
            wait('the answer', lambda: x.texts(f'said "After a {how}"'), TAKEOVER_SECONDS)
            assert time.time() - began < TAKEOVER_SECONDS * WAIT_SCALE
        found = wait('all answered', lambda: settled(x, 3))
        assert all(received(x, o['id']) == 1 and o['answers'] == 1 for o in found), found
        assert len(natives(x)) == 1, 'another native session'


def two_topics():
    with pair() as (alpha, beta, _):
        def view(n):
            [c] = n.observe()['conversations']
            [r] = natives(n)
            return c['id'], c['native_session'], r['workspace']
        for n in (alpha, beta):
            n.say(f'Hello {n.name} [fixture:file={n.name}.txt]')
            wait(f'{n.name} answered', lambda: settled(n, 1))
        views = [view(n) for n in (alpha, beta)]
        for n, other, (key, _, folder) in zip((alpha, beta), (beta, alpha), views, strict=True):
            assert key == n.key, views
            assert pathlib.Path(folder, f'{n.name}.txt').is_file() and not pathlib.Path(folder, f'{other.name}.txt').exists(), views
            # The turn is settled before its answer is sent.
            mine = wait(f'{n.name} has its answer in the chat', lambda: [
                m for m in n.bot.sent if m.get('message_thread_id') == n.thread and 'text' in m])
            assert all(other.name not in m['text'] for m in mine), mine
        assert len({v for one in views for v in one}) == 6, views
        for n in (alpha, beta):
            n.restart()
            n.say('Again')
            wait(f'{n.name} answered again', lambda: settled(n, 2))
        assert [view(n) for n in (alpha, beta)] == views, 'a topic changed its session or its folder'


def recorded():
    with Rig() as x:
        since = time.time() * 1000

        def command(name, args, needle):
            x.say(f'{name} {args}'.strip(), control={'command': name, 'args': args})
            wait(f'{name} answered', lambda: x.texts(needle))
        x.say('Hello')
        wait('the answer', lambda: x.texts('said "Hello"'))
        command('/stop', '', 'Stopped.')
        x.say('/resume', control={'command': '/resume', 'args': ''})
        wait('the resume', lambda: not x.observe()['conversations'][0]['stopped'])
        command('/goal', 'Keep it tidy', 'Goal set')
        command('/goal', 'pause', 'paused')
        command('/renew', 'a clean start', 'Session renewed')
        with contextlib.closing(sqlite3.connect(x.root / 'entry' / 'core.sqlite')) as db:
            log = [(at, json.loads(body)['kind']) for at, body in db.execute('SELECT at, body FROM outbox ORDER BY seq')]
        given = [e for _, e in log if e['event'] in ('stop_changed', 'goal_changed', 'session_renewed')]
        kinds = [e.get('stopped', e['event']) for e in given]
        assert kinds.index(True) < kinds.index(False) < kinds.index('goal_changed') < kinds.index('session_renewed'), kinds
        assert all(since - 1000 <= at <= time.time() * 1000 + 1000 for at, _ in log), log
        assert all(e.get('by') == {'kind': 'human', 'id': '100'} for e in given), given
        assert all(e.get('evidence') == 'carried' for e in given if e.get('stopped')), given
        [renewed] = [e for _, e in log if e['event'] == 'session_renewed']
        assert renewed['reason'] == 'a clean start', renewed


def told_once():
    with Rig(adapter=breakable) as x:
        x.say('Hello')
        wait('the answer', lambda: x.texts('said "Hello"'))
        (x.root / 'broken').touch()
        assert own_processes.end(x.root, name=re.escape(pathlib.Path(ADAPTER).name))
        said = [f'Message {i}' for i in range(1, 6)]
        for text in said:
            x.say(text)
            time.sleep(1)
        [told] = wait('the notice', lambda: x.texts('The session of this conversation does not open'))
        assert 'its worker ended before it opened' in told and 'what you write waits' in told, told
        assert '/renew opens a new session' in told, told
        assert not any(x.texts(text) for text in said), 'answered without a session'
        x.restart()
        time.sleep(4)
        assert x.texts('does not open') == [told] and not x.texts('is open again'), x.texts('does not open')
        (x.root / 'broken').unlink()
        x.say('Are you back?')
        wait('every message answered', lambda: settled(x, 7), 40)
        wait('and shown', lambda: all(x.texts(text) for text in (*said, 'Are you back?')))
        x.restart()
        x.say('Still there?')
        wait('the next answer', lambda: settled(x, 8) and x.texts('Still there?'))
        assert x.texts('does not open') == [told] and len(x.texts('is open again')) == 1, (x.texts('does not open'), x.texts('is open again'))
        assert all(received(x, o['id']) == 1 and o['answers'] == 1 for o in humans(x)), humans(x)


if __name__ == '__main__':
    run([('E1 a text, a reply, a voice message and a file reach the running turn', steered),
         ('E2 what came too late for a turn goes together, once, in the next', late_packet),
         ('E3 an ordinary video and a PDF are kept for the session', video_and_document),
         ('E4 a quota refusal says why and when, and the message goes by itself after it', quota),
         ('E5 the next entry serves at once when one is gone', takeover),
         ('E6 two topics side by side, each with its own conversation and folder', two_topics),
         ('E7 a Stop, a Resume, a goal and a renewal leave a dated record of who gave them', recorded),
         ('E8 a session that does not start: told once, and every message answered after it', told_once)])
