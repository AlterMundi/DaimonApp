#!/usr/bin/env python3
"""A conversation of the new core creates a topic (#1778), with no human
message behind it, through the production entry and its Telegram relay,
with the reference adapter and a fake Bot API.

T1. a turn creates a topic: createForumTopic once, in this chat; the flag
    store names the new engine as the owner of CHAT:THREAD; the conversation
    is told the thread.
T2. the answer to a creation is lost and the entry restarts: it is not
    posted again; the conversation is told it is not known.
T3. a rate limit holds the creation; an answer owed goes first.
T4. the relay lets a creation only into its chat, and only with a name.
T5. Telegram creates the topic and recording its owner fails: it stays
    created with its thread (never "not created", never posted again);
    only the record is retried, and the conversation hears the same thread.
T6. a creation held by a rate limit when the entry stops; a Stop is admitted
    while it is down. Started again, the writer never posts it ahead of
    the Stop: it is withdrawn and told (review of #1779, round 2).
G0. a turn with no human message before it creates the topic on its
    conversation's configured surface (Telegram).
G1. no human authority is needed (2026-12-19): a turn that serves another
    session's request, with no human original behind it, consults a
    conversation this core does not serve; the request is published in the
    ledger with no parent.

usage: j_topics.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import contextlib
import json
import sqlite3
import time
import urllib.error
import urllib.request

from harness import run
from j_files import CHAT, KEY, Rig, wait


def rows(x, sql):
    with contextlib.closing(sqlite3.connect(x.root / 'flag.sqlite', timeout=10)) as db:
        return db.execute(sql).fetchall()


def topics(x):
    with x.bot.lock:
        return list(x.bot.topics)


def creations(x):
    return x.observe()['topics']


def owner(x, key):
    return x.flag('owner', key)


def create():
    with Rig() as x:
        x.say('Open a room [fixture:create_topic=SabioAstra]')
        [made] = wait('the topic', lambda: topics(x))
        assert (made['chat_id'], made['name']) == (CHAT, 'SabioAstra'), made
        thread = made['message_thread_id']
        [c] = wait('created', lambda: [c for c in creations(x) if c['state']['state'] == 'created'])
        assert c['state']['thread'] == str(thread) and c['conversation'] == KEY, c
        got = owner(x, f'{CHAT}:{thread}')
        assert got['engine'] == 'new', got
        wait('the conversation is told', lambda: x.texts(f'{CHAT}:{thread}'))
        time.sleep(1)
        assert len(topics(x)) == 1


def lost():
    with Rig() as x:
        x.bot.drop_when = lambda body: 'name' in body
        x.say('Open a room [fixture:create_topic=Lost]')
        wait('the post', lambda: topics(x))
        wait('uncertain', lambda: [c for c in creations(x) if c['state']['state'] == 'uncertain'])
        wait('told', lambda: x.texts('It is not known whether the topic "Lost" was created'))
        x.restart()
        x.say('And now?')
        wait('the next answer', lambda: x.texts('And now?'))
        time.sleep(1)
        assert len(topics(x)) == 1, topics(x)
        assert [c['state']['state'] for c in creations(x)] == ['uncertain']
        assert len(x.texts('It is not known whether the topic "Lost"')) == 1


def rate_limited():
    with Rig() as x:
        x.bot.retry_after = 2
        x.bot.limit_when = lambda method, body: method == 'createForumTopic'
        x.say('Open a room [fixture:create_topic=Later]')
        wait('created', lambda: [c for c in creations(x) if c['state']['state'] == 'created'], 30)
        with x.bot.lock:
            writes = list(x.bot.writes)
        at = next(i for i, w in enumerate(writes) if w['x_limited'])
        after = writes[at + 1:]
        # Nothing is written inside the limit; the answer owed went first.
        assert after and after[0]['t'] - writes[at]['t'] >= 1.9, [w['x_method'] for w in after]
        methods = [w['x_method'] for w in writes]
        first_topic = methods.index('createForumTopic')
        assert 'sendMessage' in methods[:first_topic] or methods[at + 1] == 'sendMessage', methods
        assert len(topics(x)) == 1


def owner_conflict():
    with Rig() as x:
        key = f'{CHAT}:500'
        # The next thread the bot gives is already the old engine's.
        x.flag('assign', key, 'old')
        x.say('Open a room [fixture:create_topic=Contested]')
        [made] = wait('the topic', lambda: topics(x))
        assert made['message_thread_id'] == 500, made
        [c] = wait('posted, owner not recorded', lambda: [
            c for c in creations(x) if c['state']['state'] == 'posted' and c['state'].get('assign_error')])
        assert c['state']['thread'] == '500', c
        wait('told it exists and the record is retried', lambda: x.texts(f'conversation {key}, thread 500'))
        assert not x.texts('was not created'), x.texts('Contested')
        # The cause clears: the record is retried alone.
        with contextlib.closing(sqlite3.connect(x.root / 'flag.sqlite', timeout=10)) as db:
            db.execute('DELETE FROM owners WHERE conversation = ?', (key,))
            db.execute('DELETE FROM journal WHERE conversation = ?', (key,))
            db.commit()
        [c] = wait('created', lambda: [c for c in creations(x) if c['state']['state'] == 'created'], 30)
        assert c['state']['thread'] == '500', c
        assert owner(x, key)['engine'] == 'new'
        wait('told created', lambda: x.texts(f'was created: conversation {key}'))
        assert len(topics(x)) == 1, topics(x)


def stop_while_down():
    with Rig() as x:
        x.bot.retry_after = 60
        x.bot.limit_when = lambda method, body: method == 'createForumTopic'
        x.say('Open a room [fixture:create_topic=Pending]')
        wait('the creation held', lambda: any(w['x_limited'] for w in x.bot.writes))
        wait('asked again later', lambda: [c for c in creations(x) if c['state']['state'] == 'requested'])
        x.entry.kill()
        x.entry.wait(10)
        # The Stop comes behind other messages, as a busy topic has them:
        # the ingress takes a while to reach it.
        for n in range(150):
            x.say(f'meanwhile {n}')
        x.say('/stop', control={'command': '/stop', 'args': ''})
        x.start()
        wait('withdrawn', lambda: [c for c in creations(x) if c['state']['state'] == 'failed'])
        wait('told', lambda: [o for o in x.observe()['originals']
                              if o['author']['kind'] == 'core' and '"Pending" was not created' in o['text']])
        time.sleep(1)
        assert topics(x) == [], topics(x)
        with x.bot.lock:
            posts = [w for w in x.bot.writes if w['x_method'] == 'createForumTopic']
        assert len(posts) == 1, posts


def first_without_human():
    with Rig(cross_engine=True) as x:
        x.flag('admit', KEY, 'old', 'session_request', 'return', 'instruction:i1', json.dumps({
            'instruction': 'i1', 'text': 'Open a room [fixture:create_topic=Quiet]', 'from': f'{CHAT}:7',
            'from_name': 'Integradora', 'obligation': 'ob1', 'parent': None}))
        [made] = wait('the topic', lambda: topics(x), 30)
        assert made['name'] == 'Quiet', made
        [c] = wait('created', lambda: [c for c in creations(x) if c['state']['state'] == 'created'], 30)
        assert c['surface'] == 'telegram', c


def relay_filter():
    with Rig() as x:
        def post(body):
            req = urllib.request.Request(x.relay + '/createForumTopic', data=json.dumps(body).encode(),
                                         headers={'Content-Type': 'application/json'}, method='POST')
            try:
                with urllib.request.urlopen(req, timeout=10) as r:
                    return r.status
            except urllib.error.HTTPError as e:
                return e.code

        assert post({'chat_id': CHAT, 'name': 'Fine'}) == 200
        refused = [{'chat_id': CHAT - 1, 'name': 'Other chat'}, {'chat_id': CHAT, 'name': ''},
                   {'chat_id': CHAT, 'name': 'x' * 129}, {'chat_id': CHAT},
                   {'chat_id': CHAT, 'name': 'Extra', 'message_thread_id': 8}]
        got = [post(b) for b in refused]
        assert got == [403] * len(refused), got
        assert len(topics(x)) == 1


def request_consults():
    with Rig(cross_engine=True, ask_outside=True) as x:
        x.flag('admit', KEY, 'old', 'session_request', 'return', 'instruction:i1', json.dumps({
            'instruction': 'i1', 'text': 'Ask Alpha for me [fixture:consult=Alpha]', 'from': f'{CHAT}:7',
            'from_name': 'Integradora', 'obligation': 'ob1', 'parent': None}))
        [c] = wait('the consultation', lambda: x.observe()['consultations'])
        assert (c['to'], c['original']) == ('Alpha', None), c
        def published():
            return rows(x, "SELECT requester, consultation, body FROM requests")
        [(requester, cid, body)] = wait('the request in the ledger', published)
        body = json.loads(body)
        assert (requester, cid, body['selector'], body['parent']) == (KEY, c['id'], 'Alpha', None), body
        [o] = [o for o in x.observe()['originals'] if o['author']['kind'] == 'session']
        assert o['author']['name'] == 'Integradora', o


if __name__ == '__main__':
    run([('T1 a turn creates a topic owned by the new engine and is told its thread', create),
         ('T2 a lost answer is never posted again and is told', lost),
         ('T3 a rate limit holds the creation; the answer goes first', rate_limited),
         ('T4 the relay creates topics only in its chat, with a name', relay_filter),
         ('T5 a failed owner record keeps the created topic; only the record is retried', owner_conflict),
         ('T6 a Stop admitted while the entry is down goes before the writer', stop_while_down),
         ('G0 a turn with no human message creates on the configured surface', first_without_human),
         ('G1 a session request\'s turn consults with no human original', request_consults)])
